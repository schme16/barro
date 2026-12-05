//! The bench's side of a frame: handing it the frame's numbers, and between its runs (or at the
//! end) waiting for autosave to go quiet and checking the file it wrote against the mesh.

use std::time::{Duration, Instant};

use egui::{Context, Rect};

use super::BarroApp;
use crate::bench::{FrameStats, SaveCheck, Step, compare_saved};
use crate::io::{Progress, barro};

/// A save that hasn't settled in this long is stuck.
const SETTLE: Duration = Duration::from_secs(60);

impl BarroApp {
    pub(super) fn bench_step(&mut self, ctx: &Context, rect: Rect) {
        if self.bench.is_some() && (self.blender_bench_step(ctx) || self.open_bench_step(ctx) || self.levels_bench_step(ctx) || self.layers_bench_step(ctx) || self.remesh_bench_step(ctx) || self.decimate_bench_step(ctx) || self.extract_bench_step(ctx) || self.curve_bench_step(ctx) || self.cut_bench_step(ctx, rect) || self.boolean_bench_step(ctx) || self.history_bench_step(ctx) || self.pose_bench_step(ctx) || self.skel_bench_step(ctx) || self.border_bench_step(ctx) || self.picture_bench_step(ctx)) {
            return;
        }
        let Some(mut bench) = self.bench.take() else { return };
        let s = &self.stats;
        let stats = FrameStats { brush_ms: s.brush_ms, finish_ms: s.finish_ms, upload_bytes: s.upload_bytes, draw_ms: s.draw_ms, draw_gpu_ms: s.draw_gpu_ms, corner_gpu_ms: s.corner_gpu_ms, save_ms: s.save_ms, undo_ms: s.undo_ms, work_ms: s.work_ms };
        if bench.tick(rect, stats) == Step::Go {
            self.bench = Some(bench);
            ctx.request_repaint();
            return;
        }
        self.blender_bench_finish();
        // The strokes are over. With autosave on, the last copy has to land before it's checked.
        let check = if bench.save {
            let waited = *self.bench_wait.get_or_insert_with(Instant::now);
            if !self.files.quiet() && waited.elapsed() < SETTLE {
                self.bench = Some(bench);
                ctx.request_repaint_after(Duration::from_millis(5));
                return;
            }
            Some(self.bench_check())
        } else {
            None
        };
        self.bench_wait = None;
        if bench.end_run(check) {
            self.new_sphere(bench.level, false);
            self.bench = Some(bench);
            ctx.request_repaint();
            return;
        }
        self.files.let_go();
        bench.clean_up();
        if !bench.passed() {
            std::process::exit(1);
        }
        if !bench.keep {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// Reads the recovery file back and compares it with the mesh.
    fn bench_check(&mut self) -> SaveCheck {
        let saves = std::mem::take(&mut self.files.saves);
        let problem = match self.files.recovery_file() {
            None => Some("there is no recovery file".to_string()),
            Some(path) => match barro::read(path, &Progress::default()) {
                Err(e) => Some(format!("couldn't read the recovery file back: {e:#}")),
                Ok(file) => compare_saved(&file, &self.mesh.pos, &self.mesh.tris, self.mesh.mask.values(), &crate::sculptlayers::export(&self.mesh)),
            },
        };
        SaveCheck { saves, problem }
    }
}
