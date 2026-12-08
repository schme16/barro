//! The window's side of auto-smooth (`smooth.rs`): the **Smooth angle** slider in the View menu, and the models' normals made again when it moves.

use super::BarroApp;

impl BarroApp {
    /// The slider: how sharp a crease has to be before it stays sharp. At the right end it reads Off, and every point is the average of its faces.
    pub(super) fn smooth_ui(&mut self, ui: &mut egui::Ui) {
        let mut angle = crate::smooth::angle();
        let slider = egui::Slider::new(&mut angle, 0.0..=crate::smooth::OFF)
            .step_by(1.0)
            .custom_formatter(|v, _| if v as f32 >= crate::smooth::OFF { "Off".to_string() } else { format!("{v:.0} deg") })
            .custom_parser(|s| {
                let s = s.trim().to_lowercase();
                if s == "off" { Some(crate::smooth::OFF as f64) } else { s.trim_end_matches("deg").trim_end_matches('\u{b0}').trim().parse().ok() }
            })
            .text("Smooth angle");
        let r = ui.add(slider).on_hover_text("Faces that meet at more than this angle stay sharp, so a cube keeps its edges and a printed digit its walls; flatter than it, they blend smoothly. Off blends everything");
        // The normals are made again for every model when it is let go (or typed), not on every step of the drag.
        if (r.changed() && !r.dragged()) || r.drag_stopped() {
            if crate::smooth::set_angle(angle) {
                self.smooth_changed();
            }
            crate::smooth::save();
        }
    }

    /// Every model's normals worked out again at the new angle, and the card sent them: the one in hand through the usual dirty points, the parked
    /// ones by being sent again.
    pub(super) fn smooth_changed(&mut self) {
        for v in 0..self.mesh.pos.len() as u32 {
            self.dirty.note(v);
        }
        self.rev += 1;
        let ids: Vec<u64> = (0..self.objs.len())
            .filter(|&i| i != self.objs.active)
            .filter_map(|i| {
                let id = self.objs.list[i].id;
                let slot = self.objs.list[i].parked.as_mut()?;
                let all: Vec<u32> = (0..slot.mesh.pos.len() as u32).collect();
                slot.mesh.refresh_normals(&all);
                Some(id)
            })
            .collect();
        if let Some(r) = &mut self.renderer {
            for id in ids {
                r.forget(id);
            }
        }
        self.drawn = None;
    }
}

impl BarroApp {
    /// The slider for how many triangles a model needs before its brushes run on the card (`gpubrush.rs`), in millions. At the right end it reads Never.
    pub(super) fn gpu_brush_ui(&mut self, ui: &mut egui::Ui) {
        const TOP: f64 = 50.0;
        if self.gpu.is_none() {
            return;
        }
        let now = crate::gpubrush::threshold();
        let mut millions = if now == usize::MAX { TOP } else { now as f64 / 1e6 };
        let slider = egui::Slider::new(&mut millions, 0.0..=TOP)
            .step_by(1.0)
            .custom_formatter(|v, _| if v >= TOP { "Never".to_string() } else if v < 0.5 { "Always".to_string() } else { format!("{v:.0} million") })
            .custom_parser(|s| {
                let s = s.trim().to_lowercase();
                match s.as_str() {
                    "never" | "off" => Some(TOP),
                    "always" | "on" => Some(0.0),
                    _ => s.trim_end_matches("million").trim_end_matches('m').trim().parse().ok(),
                }
            })
            .text("Brushes on the card from");
        let r = ui.add(slider).on_hover_text("Models with at least this many triangles are sculpted on the graphics card, which keeps up where the processor can't (Draw, Clay, Inflate, Smooth, Flatten, Grab and Mask; the others, and strokes with auto-masks or dynamic topology, stay on the processor). Smaller models are quicker on the processor");
        if r.changed() || r.drag_stopped() {
            crate::gpubrush::set_threshold(if millions >= TOP { usize::MAX } else { (millions * 1e6) as usize });
            if !r.dragged() {
                crate::gpubrush::save();
            }
        }
    }
}
