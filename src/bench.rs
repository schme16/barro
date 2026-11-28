//! `BARRO_BENCH=<level>`: sculpts scripted strokes on a sphere of that detail through the real
//! input path, then prints what the frames cost and closes. Vsync is off while it runs, so
//! frame times are throughput. Compare runs taken back to back on an idle GPU.
//!
//! `BARRO_BENCH_RUNS=<n>` does it n times in one go and shows how far the runs differ (the machine
//! is shared, so one run is a guess). `BARRO_BENCH_SAVE=1` turns autosave on, reports what it costs
//! the window each frame, and checks the saved file against the mesh at the end.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Instant;

use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect};
use glam::Vec3;

use crate::io::Scene;

pub struct FrameStats {
    pub brush_ms: f32,
    pub finish_ms: f32,
    pub upload_bytes: usize,
    /// How long the card took to draw the view, waited for from the window's side.
    pub draw_ms: f32,
    /// The same draw by the card's own clock, when it has timestamp queries.
    pub draw_gpu_ms: Option<f32>,
    /// What the window's thread spent on saving this frame (taking the mesh, finished jobs).
    pub save_ms: f32,
    /// What undo or redo took the window's thread this frame (0 in a frame with neither).
    pub undo_ms: f32,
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
    save: Vec<f32>,
    /// Brush plus normals time of the frame each stroke's first dab lands in.
    starts: Vec<f32>,
    /// After the strokes, five undos then five redos, a few frames apart: each frame's time, what
    /// undo or redo took on the window's thread, and the normals that followed it.
    undo_frames: Vec<f32>,
    undo_swap: Vec<f32>,
    undo_finish: Vec<f32>,
}

/// One run's median, p95 and worst for each thing measured.
struct Summary {
    rows: Vec<(&'static str, [f32; 3])>,
}

pub struct Bench {
    pub level: u32,
    /// Input for the next frame, handed to egui by the app's raw input hook.
    pub events: Vec<Event>,
    /// Autosave is on, so the run reports it and checks the file.
    pub save: bool,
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
        Some(Bench::new(level, runs, save_on()))
    }

    fn new(level: u32, runs: u32, save: bool) -> Bench {
        Bench { level, events: Vec::new(), save, runs, run: 0, frame: 0, over: false, last: None, last_undo: None, now: Samples::default(), all: Samples::default(), summaries: Vec::new(), saves: 0, problems: Vec::new() }
    }

    /// Called once a frame with the view's rectangle.
    pub fn tick(&mut self, rect: Rect, s: FrameStats) -> Step {
        if self.over {
            return Step::Over;
        }
        let now = Instant::now();
        let f = self.frame;
        self.frame += 1;
        if f > WARM_UP {
            if let Some(last) = self.last {
                self.now.frames.push((now - last).as_secs_f32() * 1000.0);
            }
            if (f - WARM_UP) % STROKE_FRAMES == 1 {
                self.now.starts.push(s.brush_ms + s.finish_ms);
            }
            self.now.brush.push(s.brush_ms);
            self.now.finish.push(s.finish_ms);
            self.now.upload.push(s.upload_bytes);
            self.now.draw.push(s.draw_ms);
            self.now.gpu.extend(s.draw_gpu_ms);
            self.now.save.push(s.save_ms);
        }
        self.last = Some(now);
        if f < WARM_UP {
            return Step::Go;
        }
        let k = f - WARM_UP;
        let stroke = k / STROKE_FRAMES;
        if stroke >= STROKES {
            return self.undo_phase(k - STROKES * STROKE_FRAMES, now, &s);
        }
        // Each stroke a wavy line across the middle of the sphere, a little lower each time.
        let t = (k % STROKE_FRAMES) as f32 / (STROKE_FRAMES - 1) as f32;
        let c = rect.center();
        // Inside the sphere as the starting view frames it (about a quarter of the height across).
        let w = rect.height() * 0.17;
        let p = Pos2::new(c.x - w + 2.0 * w * t, c.y - w * 0.5 + stroke as f32 * w * 0.25 + (t * 12.0).sin() * 12.0);
        let mods = Modifiers::NONE;
        self.events.push(Event::PointerMoved(p));
        if k % STROKE_FRAMES == 0 {
            self.events.push(Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: true, modifiers: mods });
        } else if k % STROKE_FRAMES == STROKE_FRAMES - 1 {
            self.events.push(Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: false, modifiers: mods });
        }
        Step::Go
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
        println!("  draw ms (waited)  {}", line(&a.draw));
        if a.gpu.is_empty() {
            println!("  draw ms (card)    none: this card or driver has no timestamp queries");
        } else {
            println!("  draw ms (card)    {}", line(&a.gpu));
        }
        if self.save {
            println!("  save ms (window)  {}", line(&a.save));
        }
        println!("  stroke starts ms {}", a.starts.iter().map(|v| format!("{v:.1}")).collect::<Vec<_>>().join(" "));
        println!("  undo and redo     {UNDOS} each, {UNDO_GAP} frames apart:");
        println!("    frame ms        {}", line(&a.undo_frames));
        // The frames that did the undoing and redoing are the dearest in undo ms; the rest cost a hair for the check.
        let mut swaps = a.undo_swap.clone();
        swaps.sort_by(|x, y| y.total_cmp(x));
        swaps.truncate((UNDOS * 2 * self.runs) as usize);
        println!("    undo ms         {}", line(&swaps));
        println!("    normals ms      {}", line(&a.undo_finish));
        println!("  sent              {:.1} MB over {} frames", sent as f64 / 1e6, a.upload.len());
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
        self.save.extend(o.save);
        self.starts.extend(o.starts);
        self.undo_frames.extend(o.undo_frames);
        self.undo_swap.extend(o.undo_swap);
        self.undo_finish.extend(o.undo_finish);
    }
}

impl Summary {
    fn of(s: &Samples, save: bool) -> Summary {
        let mut rows = vec![("frame ms", row(&s.frames)), ("brush ms", row(&s.brush)), ("normals ms", row(&s.finish)), ("draw ms (waited)", row(&s.draw))];
        if !s.gpu.is_empty() {
            rows.push(("draw ms (card)", row(&s.gpu)));
        }
        if save {
            rows.push(("save ms (window)", row(&s.save)));
        }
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

/// Says why a saved file isn't the scene it should be (the points, the triangles and the mask,
/// compared exactly), or nothing when it is.
pub fn compare_saved(file: &Scene, pos: &[Vec3], tris: &[[u32; 3]], mask: &[f32]) -> Option<String> {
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
        assert_eq!(compare_saved(&scene(pos.clone()), &pos, &tris, &[]), None);
        let mut old = pos.clone();
        old[1] = Vec3::new(0.0, 1.0, 0.001);
        assert!(compare_saved(&scene(old), &pos, &tris, &[]).unwrap().contains("1 points differ"));
        assert!(compare_saved(&scene(pos[..2].to_vec()), &pos, &tris, &[]).unwrap().contains("2 points"));
        assert!(compare_saved(&scene(pos.clone()), &pos, &[[0, 2, 1]], &[]).unwrap().contains("triangles"));
    }

    #[test]
    fn the_mask_is_compared_too() {
        let pos = vec![Vec3::X, Vec3::Y, Vec3::Z];
        let mut file = scene(pos.clone());
        assert!(compare_saved(&file, &pos, &[[0, 1, 2]], &[0.5, 0.0, 0.0]).is_some(), "mesh masked, file not");
        file.layers.push(Layer { name: crate::mask::LAYER.into(), values: vec![0.5, 0.0, 0.0] });
        assert_eq!(compare_saved(&file, &pos, &[[0, 1, 2]], &[0.5, 0.0, 0.0]), None);
        assert!(compare_saved(&file, &pos, &[[0, 1, 2]], &[0.5, 0.0, 0.25]).is_some());
    }

    #[test]
    fn runs_repeat_and_the_strokes_end() {
        let mut b = Bench::new(1, 2, false);
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let stats = || FrameStats { brush_ms: 1.0, finish_ms: 1.0, upload_bytes: 0, draw_ms: 1.0, draw_gpu_ms: None, save_ms: 0.0, undo_ms: 0.0 };
        let mut frames = 0;
        while b.tick(rect, stats()) == Step::Go {
            frames += 1;
        }
        assert_eq!(frames, WARM_UP + STROKES * STROKE_FRAMES + UNDO_REST * 2 + UNDOS * 2 * UNDO_GAP, "the strokes, then the undos and redos");
        assert_eq!(b.tick(rect, stats()), Step::Over, "stays over until the run is ended");
        assert!(b.end_run(None), "a second run follows");
        assert_eq!(b.tick(rect, stats()), Step::Go);
        assert!(b.events.len() <= 2, "events left over from the first run are dropped");
        assert!(b.passed());
    }
}
