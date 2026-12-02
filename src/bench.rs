//! `BARRO_BENCH=<level>`: sculpts scripted strokes on a sphere of that detail through the real
//! input path, then prints what the frames cost and closes. Vsync is off while it runs, so
//! frame times are throughput. Compare runs taken back to back on an idle GPU.
//!
//! `BARRO_BENCH_RUNS=<n>` does it n times in one go and shows how far the runs differ (the machine
//! is shared, so one run is a guess). `BARRO_BENCH_SAVE=1` turns autosave on, reports what it costs
//! the window each frame, and checks the saved file against the mesh at the end.
//!
//! After the five wavy strokes come a few fast zigzags, each frame a whole leg of the zigzag in
//! `FAST_SAMPLES` pen samples with their own pressures (as a pen reports them between frames),
//! so the brush's share is reported for strokes that cost more than one point a frame.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Instant;

use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect};
use glam::Vec3;

use crate::io::Scene;
use crate::pen::PenSample;

pub struct FrameStats {
    pub brush_ms: f32,
    pub finish_ms: f32,
    pub upload_bytes: usize,
    /// How long the card took to draw the view, waited for from the window's side.
    pub draw_ms: f32,
    /// The same draw by the card's own clock, when it has timestamp queries.
    pub draw_gpu_ms: Option<f32>,
    /// What the corner silhouette took the card, in a frame that drew it (the card's own clock again).
    pub corner_gpu_ms: Option<f32>,
    /// What the window's thread spent on saving this frame (taking the mesh, finished jobs).
    pub save_ms: f32,
    /// What undo or redo took the window's thread this frame (0 in a frame with neither).
    pub undo_ms: f32,
    /// Everything the window's thread did in the frame, from the first key to the last panel (the wall time under a hidden display floors at about 32 ms, this doesn't).
    pub work_ms: f32,
}

/// What `tick` wants the app to do next.
#[derive(PartialEq, Debug)]
pub enum Step {
    /// Carry on; the bench has queued this frame's input.
    Go,
    /// The strokes are over. Once saving is quiet, check the file and call `end_run`.
    Over,
}

/// What the saved file turned out to be, for one run.
pub struct SaveCheck {
    /// Autosaves started during the run.
    pub saves: u32,
    /// Why the file isn't the mesh, if it isn't.
    pub problem: Option<String>,
}

#[derive(Default)]
struct Samples {
    frames: Vec<f32>,
    brush: Vec<f32>,
    finish: Vec<f32>,
    upload: Vec<usize>,
    draw: Vec<f32>,
    gpu: Vec<f32>,
    /// The corner silhouette's draws on the card, one for each frame that drew it.
    corner: Vec<f32>,
    save: Vec<f32>,
    /// Brush plus normals time of the frame each stroke's first dab lands in.
    starts: Vec<f32>,
    /// The same for the fast zigzags, each pressed the frame after the last lifted (with that stroke's last pages still on the card).
    fast_starts: Vec<f32>,
    /// After the strokes, five undos then five redos, a few frames apart: each frame's time, what
    /// undo or redo took on the window's thread, and the normals that followed it.
    undo_frames: Vec<f32>,
    undo_swap: Vec<f32>,
    undo_finish: Vec<f32>,
    undo_work: Vec<f32>,
    /// The window thread's whole work in each stroke frame.
    work: Vec<f32>,
    /// The brush's share of those same frames, kept out of the overall `brush ms`.
    undo_brush: Vec<f32>,
    /// The fast zigzags' own: brush and normals ms, and the frame.
    fast_brush: Vec<f32>,
    fast_finish: Vec<f32>,
    fast_frames: Vec<f32>,
}

/// One run's median, p95 and worst for each thing measured.
struct Summary {
    rows: Vec<(&'static str, [f32; 3])>,
}

pub struct Bench {
    pub level: u32,
    /// Input for the next frame, handed to egui by the app's raw input hook.
    pub events: Vec<Event>,
    /// What the pen reports for the next frame, handed to the pen queue by the app's raw input hook.
    pub pen: Vec<PenSample>,
    /// Autosave is on, so the run reports it and checks the file.
    pub save: bool,
    /// Leaves the window open when the strokes are over (for captures).
    pub keep: bool,
    /// Frames before the first stroke (`BARRO_BENCH_WARM_UP`; a capture asks for more, to start recording first).
    warm_up: u32,
    /// Fast zigzags (`BARRO_BENCH_FAST_STROKES`; a capture wants one).
    fast_strokes: u32,
    /// Wavy strokes before the fast zigzags (none with `BARRO_BENCH_FAST_ONLY`).
    strokes: u32,
    /// Frames a leg of the zigzag takes (`BARRO_BENCH_LEG_FRAMES`, 1 unless a capture wants it slower).
    leg_frames: u32,
    /// The wavy strokes stay within this many points of where they press (`BARRO_BENCH_REACH`; 0 is a press and no more), for a brush that
    /// is laid whole at a press, as the Stamp brush is, and so isn't a line.
    reach: Option<f32>,
    /// Frames each stroke's pointer rests over its first point before pressing (`BARRO_BENCH_HOVER`), as a hand does.
    hover: u32,
    runs: u32,
    run: u32,
    frame: u32,
    over: bool,
    last: Option<Instant>,
    last_undo: Option<Instant>,
    now: Samples,
    all: Samples,
    summaries: Vec<Summary>,
    saves: u32,
    problems: Vec<String>,
}

const WARM_UP: u32 = 30;
const STROKE_FRAMES: u32 = 60;
const STROKES: u32 = 5;
/// Frames between one undo (or redo) and the next, and how many of each.
const UNDO_GAP: u32 = 8;
const UNDOS: u32 = 5;
/// Quiet frames before the first undo and after the last redo.
const UNDO_REST: u32 = 12;
const FAST_STROKES: u32 = 3;
const FAST_FRAMES: u32 = 40;
/// Pen readings between two frames in a fast stroke (a 1000 Hz pen at about 60 frames a second).
const FAST_SAMPLES: u32 = 16;

/// Where the bench keeps its recovery file, when it made the folder itself.
static SCRATCH: OnceLock<PathBuf> = OnceLock::new();

/// Called first thing in `main`, before any other thread exists (setting variables isn't safe
/// after). With `BARRO_BENCH_SAVE` it points the recovery folder at a scratch one, so the bench
/// never touches yours, and makes autosave quick enough to happen several times a run.
pub fn prepare_env() {
    if std::env::var_os("BARRO_BENCH").is_none() || !save_on() {
        return;
    }
    // SAFETY: nothing else is running yet.
    unsafe {
        if std::env::var_os("BARRO_RECOVERY_DIR").is_none() {
            let dir = std::env::temp_dir().join(format!("barro-bench-{}", std::process::id()));
            let _ = SCRATCH.set(dir.clone());
            std::env::set_var("BARRO_RECOVERY_DIR", dir);
        }
        if std::env::var_os("BARRO_AUTOSAVE_SECS").is_none() {
            std::env::set_var("BARRO_AUTOSAVE_SECS", "0.05");
        }
    }
}

fn save_on() -> bool {
    std::env::var("BARRO_BENCH_SAVE").is_ok_and(|v| !v.is_empty() && v != "0")
}

impl Bench {
    pub fn from_env() -> Option<Bench> {
        let level = std::env::var("BARRO_BENCH").ok()?.parse().unwrap_or(8);
        let runs = std::env::var("BARRO_BENCH_RUNS").ok().and_then(|r| r.parse().ok()).filter(|r| *r > 0).unwrap_or(1);
        let on = |name: &str| std::env::var(name).is_ok_and(|v| !v.is_empty() && v != "0");
        let mut b = Bench::new(level, runs, save_on());
        b.keep = on("BARRO_BENCH_KEEP");
        if on("BARRO_BENCH_FAST_ONLY") {
            b.strokes = 0;
        }
        b.warm_up = std::env::var("BARRO_BENCH_WARM_UP").ok().and_then(|v| v.parse().ok()).unwrap_or(WARM_UP);
        b.fast_strokes = std::env::var("BARRO_BENCH_FAST_STROKES").ok().and_then(|v| v.parse().ok()).unwrap_or(FAST_STROKES);
        b.hover = std::env::var("BARRO_BENCH_HOVER").ok().and_then(|v| v.parse().ok()).filter(|v| *v < STROKE_FRAMES - 2).unwrap_or(0);
        b.leg_frames = std::env::var("BARRO_BENCH_LEG_FRAMES").ok().and_then(|v| v.parse().ok()).filter(|v| *v > 0).unwrap_or(1);
        b.reach = std::env::var("BARRO_BENCH_REACH").ok().and_then(|v| v.parse().ok()).filter(|v: &f32| *v >= 0.0);
        Some(b)
    }

    fn new(level: u32, runs: u32, save: bool) -> Bench {
        Bench { level, events: Vec::new(), pen: Vec::new(), save, keep: false, warm_up: WARM_UP, fast_strokes: FAST_STROKES, strokes: STROKES, leg_frames: 1, reach: None, hover: 0, runs, run: 0, frame: 0, over: false, last: None, last_undo: None, now: Samples::default(), all: Samples::default(), summaries: Vec::new(), saves: 0, problems: Vec::new() }
    }

    /// Called once a frame with the view's rectangle.
    pub fn tick(&mut self, rect: Rect, s: FrameStats) -> Step {
        if self.over {
            return Step::Over;
        }
        let now = Instant::now();
        let f = self.frame;
        self.frame += 1;
        // This frame's numbers belong to the input queued one tick ago.
        let fast_from = self.warm_up + self.strokes * STROKE_FRAMES;
        let undo_from = fast_from + self.fast_strokes * FAST_FRAMES;
        let fast = f > fast_from && f <= undo_from;
        if fast {
            if let Some(last) = self.last {
                self.now.fast_frames.push((now - last).as_secs_f32() * 1000.0);
            }
            self.now.fast_brush.push(s.brush_ms);
            self.now.fast_finish.push(s.finish_ms);
            if (f - fast_from) % FAST_FRAMES == 1 {
                self.now.fast_starts.push(s.brush_ms + s.finish_ms);
            }
        } else if f > self.warm_up {
            if let Some(last) = self.last {
                self.now.frames.push((now - last).as_secs_f32() * 1000.0);
            }
            if f <= fast_from && (f - self.warm_up) % STROKE_FRAMES == self.hover + 1 {
                self.now.starts.push(s.brush_ms + s.finish_ms);
            }
            // The undo and redo frames (and the rests round them) are reported on their own, so the
            // strokes' median isn't pulled down by a long tail of idle frames.
            if f > undo_from {
                self.now.undo_brush.push(s.brush_ms);
            } else {
                self.now.brush.push(s.brush_ms);
                self.now.work.push((s.work_ms - s.draw_ms).max(0.0));
            }
            self.now.finish.push(s.finish_ms);
            self.now.upload.push(s.upload_bytes);
            self.now.draw.push(s.draw_ms);
            // A frame that drew the corner silhouette too is the two passes together; the corner's own share is kept apart.
            self.now.gpu.extend(s.draw_gpu_ms.map(|m| m + s.corner_gpu_ms.unwrap_or(0.0)));
            self.now.corner.extend(s.corner_gpu_ms);
            self.now.save.push(s.save_ms);
        }
        self.last = Some(now);
        if f < self.warm_up {
            return Step::Go;
        }
        let k = f - self.warm_up;
        let stroke = k / STROKE_FRAMES;
        if k >= self.strokes * STROKE_FRAMES {
            let k = k - self.strokes * STROKE_FRAMES;
            if k < self.fast_strokes * FAST_FRAMES {
                self.fast_zigzag(rect, k / FAST_FRAMES, k % FAST_FRAMES);
                return Step::Go;
            }
            return self.undo_phase(k - self.fast_strokes * FAST_FRAMES, now, &s);
        }
        // Each stroke a wavy line across the middle of the sphere, a little lower each time.
        let at = (k % STROKE_FRAMES).saturating_sub(self.hover);
        let t = at as f32 / (STROKE_FRAMES - 1 - self.hover) as f32;
        let c = rect.center();
        // Inside the sphere as the starting view frames it (about a quarter of the height across).
        let w = rect.height() * 0.17;
        let mut p = Pos2::new(c.x - w + 2.0 * w * t, c.y - w * 0.5 + stroke as f32 * w * 0.25 + (t * 12.0).sin() * 12.0);
        if let Some(reach) = self.reach {
            let start = Pos2::new(c.x - w, c.y - w * 0.5 + stroke as f32 * w * 0.25);
            let away = p - start;
            if away.length() > reach {
                p = start + away.normalized() * reach;
            }
        }
        let mods = Modifiers::NONE;
        self.events.push(Event::PointerMoved(p));
        if k % STROKE_FRAMES == self.hover {
            self.events.push(Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: true, modifiers: mods });
        } else if k % STROKE_FRAMES == STROKE_FRAMES - 1 {
            self.events.push(Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: false, modifiers: mods });
        }
        Step::Go
    }

    /// One frame of a fast zigzag: a leg across the sphere in `FAST_SAMPLES` samples, each a
    /// pointer move and a pen reading with a pressure that swells and eases along each leg.
    fn fast_zigzag(&mut self, rect: Rect, stroke: u32, frame: u32) {
        let c = rect.center();
        let w = rect.height() * 0.17;
        let mods = Modifiers::NONE;
        let legs = self.leg_frames as f32;
        let point = |frame: u32, i: u32| {
            // Across and back in legs of `leg_frames` frames, the stroke drifting down as it goes.
            let along = i as f32 / FAST_SAMPLES as f32;
            let u = (frame as f32 + along) / legs % 2.0;
            let leg = if u < 1.0 { -1.0 + 2.0 * u } else { 1.0 - 2.0 * (u - 1.0) };
            let y = c.y - w * 0.8 + stroke as f32 * w * 0.45 + (frame as f32 + along) / FAST_FRAMES as f32 * w * 1.6;
            Pos2::new(c.x + w * leg, y)
        };
        for i in 0..FAST_SAMPLES {
            let p = point(frame, i);
            // Pressing hardest mid-leg and easing off into each turn, as a hand does.
            let u = (frame as f32 + i as f32 / FAST_SAMPLES as f32) / legs;
            let pressure = 0.1 + 0.9 * (u.fract() * std::f32::consts::PI).sin();
            self.events.push(Event::PointerMoved(p));
            self.pen.push(PenSample { pressure, touching: true, ..Default::default() });
            if frame == 0 && i == 0 {
                self.events.push(Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: true, modifiers: mods });
            }
        }
        if frame == FAST_FRAMES - 1 {
            let p = point(frame, FAST_SAMPLES - 1);
            self.events.push(Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: false, modifiers: mods });
            self.pen.push(PenSample::default());
        }
    }

    /// Closes the run that just ended (with what the saved file showed, when autosave was on).
    /// True when there's another run to do; the app then starts a fresh sphere.
    /// Undoes the strokes one by one, then redoes them, noting what each frame cost. The first
    /// frames are a rest, so the last stroke's own cost (and its packing, on the worker) has gone.
    fn undo_phase(&mut self, j: u32, now: Instant, s: &FrameStats) -> Step {
        let rest = UNDO_REST;
        if j >= rest + UNDOS * 2 * UNDO_GAP + rest {
            self.over = true;
            return Step::Over;
        }
        if j >= rest {
            if let Some(last) = self.last_undo.replace(now) {
                self.now.undo_frames.push((now - last).as_secs_f32() * 1000.0);
            }
            self.now.undo_swap.push(s.undo_ms);
            self.now.undo_finish.push(s.finish_ms);
            self.now.undo_work.push(s.work_ms);
            let at = j - rest;
            if at % UNDO_GAP == 0 && at / UNDO_GAP < UNDOS * 2 {
                let key = if at / UNDO_GAP < UNDOS { Key::Z } else { Key::Y };
                for pressed in [true, false] {
                    self.events.push(Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers: Modifiers::COMMAND });
                }
            }
        }
        Step::Go
    }

    pub fn end_run(&mut self, check: Option<SaveCheck>) -> bool {
        if let Some(c) = check {
            self.saves += c.saves;
            if c.saves == 0 {
                self.problems.push(format!("run {}: no autosave ran, so there was nothing to check", self.run + 1));
            }
            if let Some(p) = c.problem {
                self.problems.push(format!("run {}: {p}", self.run + 1));
            }
        }
        // A read from the card that named a page the model doesn't have is refused by the app (it used to crash it); a bench that saw one has failed.
        let rejected = crate::mesh::rejected_pages();
        if rejected > 0 {
            self.problems.push(format!("run {}: {rejected} page numbers from the card were refused (a bad read), so the card's strokes can't be trusted", self.run + 1));
        }
        let n = std::mem::take(&mut self.now);
        self.summaries.push(Summary::of(&n, self.save));
        self.all.add(n);
        self.run += 1;
        if self.run < self.runs {
            self.frame = 0;
            self.over = false;
            self.last = None;
            self.last_undo = None;
            self.events.clear();
            self.pen.clear();
            return true;
        }
        self.report();
        false
    }

    /// Whether the saved file matched the mesh in every run (always true with autosave off).
    pub fn passed(&self) -> bool {
        self.problems.is_empty()
    }

    /// Removes the scratch recovery folder, if the bench made one.
    pub fn clean_up(&self) {
        if let Some(dir) = SCRATCH.get() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    fn report(&self) {
        let a = &self.all;
        let sent: usize = a.upload.iter().sum();
        let runs = if self.runs > 1 { format!(", {} runs", self.runs) } else { String::new() };
        println!("bench: level {} ({} triangles){runs}", self.level, 20 * 4usize.pow(self.level));
        println!("  frame ms          {}", line(&a.frames));
        println!("  brush ms          {}", line(&a.brush));
        println!("  normals ms        {}", line(&a.finish));
        println!("  window ms         {} (the whole frame's work on the window's thread less the wait for the card, strokes only)", line(&a.work));
        println!("  draw ms (waited)  {}", line(&a.draw));
        if a.gpu.is_empty() {
            println!("  draw ms (card)    none: this card or driver has no timestamp queries");
        } else {
            println!("  draw ms (card)    {}", line(&a.gpu));
        }
        if !a.corner.is_empty() {
            println!("  corner ms (card)  {}  ({} of {} frames drew it)", line(&a.corner), a.corner.len(), a.frames.len());
        }
        if self.save {
            println!("  save ms (window)  {}", line(&a.save));
        }
        println!("  fast zigzags      {} strokes of {} frames, {} pen samples a frame", self.fast_strokes, FAST_FRAMES, FAST_SAMPLES);
        println!("    brush ms        {}", line(&a.fast_brush));
        println!("    normals ms      {}", line(&a.fast_finish));
        println!("    frame ms        {}", line(&a.fast_frames));
        println!("  stroke starts ms {}", a.starts.iter().map(|v| format!("{v:.1}")).collect::<Vec<_>>().join(" "));
        println!("  fast starts ms   {}", a.fast_starts.iter().map(|v| format!("{v:.1}")).collect::<Vec<_>>().join(" "));
        println!("  undo and redo     {UNDOS} each, {UNDO_GAP} frames apart:");
        println!("    frame ms        {}", line(&a.undo_frames));
        // The frames that did the undoing and redoing are the dearest in undo ms; the rest cost a hair for the check.
        let mut swaps = a.undo_swap.clone();
        swaps.sort_by(|x, y| y.total_cmp(x));
        swaps.truncate((UNDOS * 2 * self.runs) as usize);
        println!("    undo ms         {}", line(&swaps));
        println!("    normals ms      {}", line(&a.undo_finish));
        println!("    window ms       {} (the whole frame's work on the window's thread; the frame ms above floors at about 32 under a hidden display)", line(&a.undo_work));
        println!("    brush ms        {} (not in the overall brush ms)", line(&a.undo_brush));
        println!("  sent              {:.1} MB over {} frames", sent as f64 / 1e6, a.upload.len());
        if crate::mesh::rejected_pages() > 0 {
            println!("  BAD READS         {} page numbers from the card were refused", crate::mesh::rejected_pages());
        }
        if self.save {
            if self.problems.is_empty() {
                println!("  autosave          {} saves over {} run(s); the last file matched the mesh in every run", self.saves, self.runs);
            } else {
                println!("  autosave          {} saves; THE SAVED FILE IS WRONG:", self.saves);
                for p in &self.problems {
                    println!("    {p}");
                }
            }
        }
        if self.summaries.len() > 1 {
            println!("  spread over {} runs: each run's median, then each run's p95 (min, median, p95, worst)", self.summaries.len());
            for (i, what) in ["median", "p95"].into_iter().enumerate() {
                println!("   {what}");
                for (j, (name, _)) in self.summaries[0].rows.iter().enumerate() {
                    let per_run: Vec<f32> = self.summaries.iter().map(|s| s.rows[j].1[i]).collect();
                    let sp = spread(&per_run);
                    println!("    {name:<17} {:7.2} {:7.2} {:7.2} {:7.2}", sp[0], sp[1], sp[2], sp[3]);
                }
            }
        }
    }
}

impl Samples {
    fn add(&mut self, o: Samples) {
        self.frames.extend(o.frames);
        self.brush.extend(o.brush);
        self.finish.extend(o.finish);
        self.upload.extend(o.upload);
        self.draw.extend(o.draw);
        self.gpu.extend(o.gpu);
        self.corner.extend(o.corner);
        self.save.extend(o.save);
        self.starts.extend(o.starts);
        self.fast_starts.extend(o.fast_starts);
        self.undo_frames.extend(o.undo_frames);
        self.undo_swap.extend(o.undo_swap);
        self.undo_finish.extend(o.undo_finish);
        self.undo_work.extend(o.undo_work);
        self.work.extend(o.work);
        self.undo_brush.extend(o.undo_brush);
        self.fast_brush.extend(o.fast_brush);
        self.fast_finish.extend(o.fast_finish);
        self.fast_frames.extend(o.fast_frames);
    }
}

impl Summary {
    fn of(s: &Samples, save: bool) -> Summary {
        let mut rows = vec![("frame ms", row(&s.frames)), ("brush ms", row(&s.brush)), ("normals ms", row(&s.finish)), ("draw ms (waited)", row(&s.draw))];
        if !s.gpu.is_empty() {
            rows.push(("draw ms (card)", row(&s.gpu)));
        }
        if !s.corner.is_empty() {
            rows.push(("corner ms (card)", row(&s.corner)));
        }
        if save {
            rows.push(("save ms (window)", row(&s.save)));
        }
        rows.push(("fast brush ms", row(&s.fast_brush)));
        Summary { rows }
    }
}

/// The value a fraction of the way up a sorted list.
fn at(sorted: &[f32], q: f32) -> f32 {
    sorted.get(((sorted.len() as f32 - 1.0) * q) as usize).copied().unwrap_or(0.0)
}

fn sorted(v: &[f32]) -> Vec<f32> {
    let mut v = v.to_vec();
    v.sort_by(f32::total_cmp);
    v
}

/// Median, p95 and worst.
fn row(v: &[f32]) -> [f32; 3] {
    let v = sorted(v);
    [at(&v, 0.5), at(&v, 0.95), at(&v, 1.0)]
}

/// Min, median, p95 and worst of a list of values (one per run).
fn spread(v: &[f32]) -> [f32; 4] {
    let v = sorted(v);
    [at(&v, 0.0), at(&v, 0.5), at(&v, 0.95), at(&v, 1.0)]
}

fn line(v: &[f32]) -> String {
    let [m, p, x] = row(v);
    format!("median {m:6.2}  p95 {p:6.2}  max {x:6.2}")
}

/// Says why a saved file isn't the scene it should be (the points, the triangles, the mask and the sculpt
/// layers `sculpt` (as `sculptlayers::export` makes them), compared exactly), or nothing when it is.
pub fn compare_saved(file: &Scene, pos: &[Vec3], tris: &[[u32; 3]], mask: &[f32], sculpt: &[crate::io::Layer]) -> Option<String> {
    if file.pos.len() != pos.len() {
        return Some(format!("the file has {} points, the mesh {}", file.pos.len(), pos.len()));
    }
    let differs = |i: usize| file.pos[i].to_array().map(f32::to_bits) != pos[i].to_array().map(f32::to_bits);
    if let Some(i) = (0..pos.len()).find(|&i| differs(i)) {
        let bad = (0..pos.len()).filter(|&i| differs(i)).count();
        return Some(format!("{bad} points differ from the mesh (the first is {i} in page {}: file {:?}, mesh {:?})", i / crate::mesh::PAGE, file.pos[i], pos[i]));
    }
    if file.tris.as_slice() != tris {
        return Some("the triangles differ".into());
    }
    let saved_mask = file.layers.iter().find(|l| l.name == crate::mask::LAYER).map(|l| l.values.as_slice()).unwrap_or(&[]);
    if saved_mask.len() != mask.len() || saved_mask.iter().zip(mask).any(|(a, b)| a.to_bits() != b.to_bits()) {
        return Some("the mask differs".into());
    }
    let saved: Vec<&crate::io::Layer> = file.layers.iter().filter(|l| crate::sculptlayers::is_saved(&l.name)).collect();
    if saved.len() != sculpt.len() {
        return Some(format!("the file has {} sculpt layer channels, the mesh {}", saved.len(), sculpt.len()));
    }
    for want in sculpt {
        match saved.iter().find(|l| l.name == want.name) {
            None => return Some(format!("the file has no sculpt layer channel {}", want.name.split('|').next().unwrap_or(""))),
            Some(got) if got.values.len() != want.values.len() || got.values.iter().zip(&want.values).any(|(a, b)| a.to_bits() != b.to_bits()) => {
                return Some(format!("the sculpt layer channel {} differs", want.name.split('|').next().unwrap_or("")));
            }
            Some(_) => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::Layer;

    fn scene(pos: Vec<Vec3>) -> Scene {
        Scene { pos, tris: std::sync::Arc::new(vec![[0, 1, 2]]), ..Default::default() }
    }

    #[test]
    fn spread_runs_from_best_to_worst() {
        let v = [5.0, 1.0, 3.0, 2.0, 4.0];
        assert_eq!(spread(&v), [1.0, 3.0, 4.0, 5.0]);
        assert_eq!(row(&v), [3.0, 4.0, 5.0]);
        assert_eq!(row(&[]), [0.0; 3]);
    }

    #[test]
    fn a_stale_point_in_the_file_is_caught() {
        let pos = vec![Vec3::X, Vec3::Y, Vec3::Z];
        let tris = [[0, 1, 2]];
        assert_eq!(compare_saved(&scene(pos.clone()), &pos, &tris, &[], &[]), None);
        let mut old = pos.clone();
        old[1] = Vec3::new(0.0, 1.0, 0.001);
        assert!(compare_saved(&scene(old), &pos, &tris, &[], &[]).unwrap().contains("1 points differ"));
        assert!(compare_saved(&scene(pos[..2].to_vec()), &pos, &tris, &[], &[]).unwrap().contains("2 points"));
        assert!(compare_saved(&scene(pos.clone()), &pos, &[[0, 2, 1]], &[], &[]).unwrap().contains("triangles"));
    }

    #[test]
    fn the_mask_is_compared_too() {
        let pos = vec![Vec3::X, Vec3::Y, Vec3::Z];
        let mut file = scene(pos.clone());
        assert!(compare_saved(&file, &pos, &[[0, 1, 2]], &[0.5, 0.0, 0.0], &[]).is_some(), "mesh masked, file not");
        file.layers.push(Layer { name: crate::mask::LAYER.into(), values: vec![0.5, 0.0, 0.0] });
        assert_eq!(compare_saved(&file, &pos, &[[0, 1, 2]], &[0.5, 0.0, 0.0], &[]), None);
        assert!(compare_saved(&file, &pos, &[[0, 1, 2]], &[0.5, 0.0, 0.25], &[]).is_some());
    }

    #[test]
    fn runs_repeat_and_the_strokes_end() {
        let mut b = Bench::new(1, 2, false);
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let stats = || FrameStats { brush_ms: 1.0, finish_ms: 1.0, upload_bytes: 0, draw_ms: 1.0, draw_gpu_ms: None, corner_gpu_ms: None, save_ms: 0.0, undo_ms: 0.0, work_ms: 1.0 };
        let mut frames = 0;
        let (mut moves, mut readings) = (0, 0);
        while b.tick(rect, stats()) == Step::Go {
            frames += 1;
            moves += b.events.iter().filter(|e| matches!(e, Event::PointerMoved(_))).count();
            readings += b.pen.len();
            b.events.clear();
            b.pen.clear();
        }
        let fast = (FAST_STROKES * FAST_FRAMES * FAST_SAMPLES) as usize;
        assert_eq!(moves, STROKES as usize * STROKE_FRAMES as usize + fast, "a fast frame gives every sample a pointer move");
        assert_eq!(readings, fast + FAST_STROKES as usize, "and a pen reading, plus one lift-off a stroke");
        assert_eq!(frames, WARM_UP + STROKES * STROKE_FRAMES + FAST_STROKES * FAST_FRAMES + UNDO_REST * 2 + UNDOS * 2 * UNDO_GAP, "the strokes, the fast zigzags, then the undos and redos");
        assert_eq!(b.tick(rect, stats()), Step::Over, "stays over until the run is ended");
        assert!(b.end_run(None), "a second run follows");
        assert_eq!(b.tick(rect, stats()), Step::Go);
        assert!(b.events.len() <= 2, "events left over from the first run are dropped");
        assert!(b.passed());
    }
}
