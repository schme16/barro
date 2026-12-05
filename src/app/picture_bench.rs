//! `BARRO_BENCH=<level> BARRO_BENCH_PICTURE=<spec>` with `BARRO_PICTURE_TO=<folder>`: the bench asks for a picture (or a turntable) as
//! File > Save a picture would, and says how long it took from the ask to the file and what the window's own thread spent in each frame
//! meanwhile. `<spec>` is `raster:7680x4320`, `raster:3840x2160:transparent`, `traced:3840x2160:256` (samples a pixel) or `turntable:1280x720:48`
//! (frames). It closes the window when the file is written.

use std::time::Instant;

use egui::Context;

use super::BarroApp;
use super::picture::Settings;
use crate::picture::{Background, Engine, Size};

pub struct PictureBench {
    turntable: bool,
    settings: Settings,
    phase: Phase,
    started: Instant,
    frames: Vec<f32>,
    free: Vec<f32>,
}

enum Phase {
    Warm(u32),
    Going,
}

impl PictureBench {
    pub fn from_env() -> Option<PictureBench> {
        let spec = std::env::var("BARRO_BENCH_PICTURE").ok()?;
        let mut it = spec.split(':');
        let kind = it.next()?;
        let (w, h) = it.next()?.split_once('x')?;
        let size = Size::Set(w.parse().ok()?, h.parse().ok()?);
        let more = it.next().unwrap_or("");
        let mut settings = Settings { size, ..Settings::default() };
        match kind {
            "raster" => settings.background = if more == "transparent" { Background::Transparent } else { Background::Studio },
            "traced" => {
                settings.engine = Engine::Traced;
                settings.samples = more.parse().unwrap_or(64);
            }
            "turntable" => settings.frames = more.parse().unwrap_or(48),
            _ => return None,
        }
        Some(PictureBench { turntable: kind == "turntable", settings, phase: Phase::Warm(30), started: Instant::now(), frames: Vec::new(), free: Vec::new() })
    }

    fn say(&self, what: &str) {
        let stat = |v: &[f32]| {
            let mut v = v.to_vec();
            v.sort_by(f32::total_cmp);
            let at = |p: f32| v.get(((v.len().max(1) - 1) as f32 * p).round() as usize).copied().unwrap_or(0.0);
            format!("median {:.1}, p95 {:.1}, worst {:.1}", at(0.5), at(0.95), at(1.0))
        };
        println!("picture: {what}: {} frames, window ms {}; without the wait for the card: {}", self.frames.len(), stat(&self.frames), stat(&self.free));
    }
}

impl BarroApp {
    /// Called once a frame by the bench. True while it's going (the strokes wait).
    pub(super) fn picture_bench_step(&mut self, ctx: &Context) -> bool {
        let Some(mut b) = self.picture_bench.take() else { return false };
        match b.phase {
            Phase::Warm(0) => {
                self.picture.settings = b.settings;
                let dir = self.picture.folder.clone().expect("BARRO_PICTURE_TO is the folder the bench writes to");
                let name = format!("bench {}", if b.turntable { "turntable.mp4" } else if b.settings.engine == Engine::Traced { "traced.png" } else { "raster.png" });
                if b.turntable {
                    self.picture.ask_turntable(dir.join(name));
                } else {
                    self.picture.ask_still(dir.join(name));
                }
                b.started = Instant::now();
                b.phase = Phase::Going;
                println!("picture: {} triangles, {:?}", self.mesh.tris.len(), b.settings);
            }
            Phase::Warm(n) => b.phase = Phase::Warm(n - 1),
            Phase::Going => {
                // Frames from the ask on; the first one or two have the job starting.
                b.frames.push(self.stats.work_ms);
                b.free.push((self.stats.work_ms - self.stats.waited_ms).max(0.0));
                if !self.picture.working() && b.started.elapsed().as_millis() > 500 {
                    println!("picture: {:.2} s from the ask to the file", b.started.elapsed().as_secs_f32());
                    b.say("the window while it was made");
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return true;
                }
            }
        }
        self.picture_bench = Some(b);
        ctx.request_repaint();
        true
    }
}
