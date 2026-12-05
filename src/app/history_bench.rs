//! `BARRO_BENCH=<level> BARRO_BENCH_HISTORY=<n>`: before its strokes, the bench makes n Draw strokes (three dabs
//! each, through the real stroke and history code, not the pointer), scrubs the History panel's way back to the
//! start and forward to the end, pins the model, walks back again and paints the pin back with the History brush.
//! It says what each part cost the window's thread: the worst frame while it walked, the pin's copy and
//! packing, and a History dab beside a Smooth dab at the same size on the same clay.

use std::time::Instant;

use egui::Context;
use glam::Vec3;

use super::BarroApp;
use crate::brush::{Before, Dab, Stroke, Tool};

pub struct HistoryBench {
    strokes: usize,
    phase: Phase,
    frames: Vec<f32>,
    undo: Vec<f32>,
    finish: Vec<f32>,
    /// The window's thread without its wait for the card, and the bytes sent to the card, a frame.
    cpu: Vec<f32>,
    up: Vec<f32>,
    /// The place the scrub is going to, and whether to ask for it one undo or redo at a time (the way it was before the panel).
    goal: usize,
    singly: bool,
    started: Instant,
}

enum Phase {
    Make(usize),
    Settle(u32),
    Back,
    Forward,
    /// Frames of the pen at rest, which top the pages of points up for the next save (and pin) a few at a time, as the window does.
    Rest(u32),
    Pinning(Instant),
    Away,
    Brush,
}

fn pct(v: &mut [f32], p: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f32::total_cmp);
    v[((v.len() - 1) as f32 * p).round() as usize]
}

impl HistoryBench {
    pub fn from_env() -> Option<HistoryBench> {
        let strokes: usize = std::env::var("BARRO_BENCH_HISTORY").ok()?.parse().ok()?;
        (strokes > 0).then(|| HistoryBench { strokes, phase: Phase::Make(0), frames: Vec::new(), undo: Vec::new(), finish: Vec::new(), cpu: Vec::new(), up: Vec::new(), goal: 0, singly: std::env::var_os("BARRO_BENCH_HISTORY_SINGLY").is_some(), started: Instant::now() })
    }
}

/// Where the i-th dab goes: a spiral over the sphere, so strokes overlap a little.
fn spot(i: usize, radius: f32) -> Vec3 {
    let y = 1.0 - 2.0 * ((i as f32 * 0.61803) % 1.0);
    let ring = (1.0 - y * y).max(0.0).sqrt();
    let a = i as f32 * 2.399963;
    Vec3::new(ring * a.cos(), y, ring * a.sin()) * radius
}

impl BarroApp {
    /// Starts the walk to `place`: by the panel's goal, or with a request for every step (what a held Ctrl+Z does).
    fn scrub_to(&mut self, b: &mut HistoryBench, place: usize) {
        b.goal = place;
        if b.singly {
            let at = self.history.position();
            for _ in 0..at.abs_diff(place) {
                self.history.request(place > at);
            }
        } else {
            self.history.goto(place);
        }
    }

    /// Called once a frame by the bench. True while the history parts are still going (the strokes wait).
    pub(super) fn history_bench_step(&mut self, ctx: &Context) -> bool {
        let Some(mut b) = self.history_bench.take() else { return false };
        let dt = self.stats.work_ms;
        let bounds = self.mesh.bounds();
        let at = bounds.centre();
        let size = ((bounds.max - bounds.min).max_element() * 0.5).max(1e-3);
        match b.phase {
            Phase::Make(i) => {
                if i >= b.strokes {
                    b.phase = Phase::Settle(30);
                } else {
                    let mut stroke = Stroke::begin(Tool::Draw, &self.mesh, Before::default());
                    for k in 0..3 {
                        let centre = at + spot(i * 3 + k, size);
                        stroke.dab(&mut self.mesh, Dab { centre, radius: size * 0.2, strength: 0.8, invert: false }, &mut self.dirty);
                    }
                    self.dirty.finish(&mut self.mesh);
                    let before = stroke.before;
                    self.keep_step(crate::brush::Step { verts: before.verts, pos: before.pos, mask: before.mask, sets_tris: before.sets_tris, sets_old: before.sets_old, ..Default::default() });
                    self.history.label("Draw");
                    b.phase = Phase::Make(i + 1);
                }
            }
            Phase::Settle(0) => {
                println!("history: {} strokes made on {} points, {} held", self.history.len(), self.mesh.pos.len(), crate::history::size_text(self.history.stats().used));
                self.scrub_to(&mut b, 0);
                b.frames.clear();
                b.undo.clear();
                b.finish.clear();
                b.cpu.clear();
                b.up.clear();
                b.started = Instant::now();
                b.phase = Phase::Back;
            }
            Phase::Settle(n) => b.phase = Phase::Settle(n - 1),
            Phase::Back | Phase::Forward => {
                b.frames.push(dt);
                b.undo.push(self.stats.undo_ms);
                b.finish.push(self.stats.finish_ms);
                b.cpu.push((dt - self.stats.draw_ms).max(0.0));
                b.up.push(self.stats.upload_bytes as f32 / 1024.0);
                if self.history.position() == b.goal && self.history.walking().is_none() && !self.history.busy() && !self.swapping() {
                    let back = matches!(b.phase, Phase::Back);
                    let wall = b.started.elapsed().as_secs_f32() * 1000.0;
                    let (mut f, mut u, mut n) = (b.frames.clone(), b.undo.clone(), b.finish.clone());
                    let (mut c, mut k) = (b.cpu.clone(), b.up.clone());
                    println!(
                        "history: scrub {} to step {}: {:.0} ms over {} frames; frame median {:.1}, p95 {:.1}, worst {:.1} ms; undo on the window median {:.2}, worst {:.2} ms; normals and bounds median {:.1}, worst {:.1} ms; without the card's wait median {:.1}, p95 {:.1}, worst {:.1} ms; sent to the card median {:.0}, worst {:.0} KB",
                        if back { "back" } else { "forward" },
                        self.history.position(),
                        wall,
                        f.len(),
                        pct(&mut f, 0.5),
                        pct(&mut f, 0.95),
                        pct(&mut f, 1.0),
                        pct(&mut u, 0.5),
                        pct(&mut u, 1.0),
                        pct(&mut n, 0.5),
                        pct(&mut n, 1.0),
                        pct(&mut c, 0.5),
                        pct(&mut c, 0.95),
                        pct(&mut c, 1.0),
                        pct(&mut k, 0.5),
                        pct(&mut k, 1.0)
                    );
                    b.cpu.clear();
                    b.up.clear();
                    b.frames.clear();
                    b.undo.clear();
                    b.finish.clear();
                    b.started = Instant::now();
                    if back {
                        self.scrub_to(&mut b, self.history.len());
                        b.phase = Phase::Forward;
                    } else {
                        // Straight off a scrub every page of points has moved, so this is the dearest a pin can be.
                        let t = Instant::now();
                        match self.pin_now() {
                            Ok(_) => println!("history: pin straight after the scrub copied the pages that moved in {:.1} ms on the window", t.elapsed().as_secs_f32() * 1000.0),
                            Err(e) => println!("history: pin refused: {e}"),
                        }
                        self.history.unpin_all();
                        b.phase = Phase::Rest(60);
                    }
                }
            }
            Phase::Rest(0) => {
                let t = Instant::now();
                match self.pin_now() {
                    Ok(_) => println!("history: pin after the pen rested copied the points in {:.2} ms on the window", t.elapsed().as_secs_f32() * 1000.0),
                    Err(e) => println!("history: pin refused: {e}"),
                }
                b.phase = Phase::Pinning(Instant::now());
            }
            Phase::Rest(n) => {
                self.files.pos_cache.top_up(&self.mesh.pos, 64);
                b.phase = Phase::Rest(n - 1);
            }
            Phase::Pinning(t) => {
                let raw = self.mesh.pos.len() * 12;
                let Some(bytes) = self.history.pin_info().map(|p| p.bytes) else {
                    self.history_bench = None;
                    return false;
                };
                if bytes != raw || t.elapsed().as_secs() > 60 {
                    println!("history: pin {} raw, {} packed after {:.0} ms on the worker", crate::history::size_text(raw), crate::history::size_text(bytes), t.elapsed().as_secs_f32() * 1000.0);
                    self.scrub_to(&mut b, 0);
                    b.phase = Phase::Away;
                }
            }
            Phase::Away => {
                if self.history.position() == b.goal && self.history.walking().is_none() && !self.history.busy() && !self.swapping() {
                    b.started = Instant::now();
                    b.frames.clear();
                    b.phase = Phase::Brush;
                }
            }
            Phase::Brush => {
                let Ok(pin) = self.history.pin_points(true, &self.mesh) else {
                    // Still unpacking, or nothing to paint from.
                    b.frames.push(0.0);
                    if b.frames.len() > 600 {
                        println!("history: the pin never came back");
                        return false;
                    }
                    self.history_bench = Some(b);
                    ctx.request_repaint();
                    return true;
                };
                println!("history: pin unpacked for the brush in {:.0} ms on the worker ({} frames)", b.started.elapsed().as_secs_f32() * 1000.0, b.frames.len());
                let dabs = 40;
                let ms = |tool: Tool, pin: Option<std::sync::Arc<Vec<Vec3>>>, mesh: &mut crate::mesh::SculptMesh, dirty: &mut crate::brush::Dirty| {
                    let mut stroke = Stroke::begin(tool, mesh, Before::default());
                    if let Some(pin) = pin {
                        stroke.pinned(pin);
                    }
                    let mut times = Vec::new();
                    for i in 0..dabs {
                        let centre = at + spot(i, size);
                        let t = Instant::now();
                        stroke.dab(mesh, Dab { centre, radius: size * 0.2, strength: 0.8, invert: false }, dirty);
                        dirty.finish(mesh);
                        times.push(t.elapsed().as_secs_f32() * 1000.0);
                    }
                    times
                };
                let mut history = ms(Tool::History, Some(pin), &mut self.mesh, &mut self.dirty);
                let mut smooth = ms(Tool::Smooth, None, &mut self.mesh, &mut self.dirty);
                println!(
                    "history: History brush dab (with finish) median {:.2}, p95 {:.2}, worst {:.2} ms; Smooth at the same size and places: median {:.2}, p95 {:.2}, worst {:.2} ms",
                    pct(&mut history, 0.5),
                    pct(&mut history, 0.95),
                    pct(&mut history, 1.0),
                    pct(&mut smooth, 0.5),
                    pct(&mut smooth, 0.95),
                    pct(&mut smooth, 1.0)
                );
                self.history.unpin_all();
                println!("history: done");
                return false;
            }
        }
        self.history_bench = Some(b);
        ctx.request_repaint();
        true
    }
}
