//! Undo and redo in the window: asking for them, collecting what the history worker finished,
//! swapping a rebuilt mesh in, and the quiet account of the memory they hold.

use std::time::Instant;

use super::BarroApp;
use crate::history::{self, Built, MB};
use crate::io::snapshot::PageCache;

/// The sizes the menu offers, in megabytes.
const CHOICES: [u64; 7] = [256, 512, 1024, 2048, 4096, 8192, 16384];

impl BarroApp {
    /// Once a frame, after the keys were read and before the view is drawn.
    pub(super) fn history_frame(&mut self, ctx: &egui::Context) {
        let started = Instant::now();
        // The History brush's pin is unpacked while the brush is in hand, and let go of when it isn't.
        let _ = self.history.pin_points(self.tool == crate::brush::Tool::History, &self.mesh);
        // What the last frame's walk cost to finish, now that its normals and bounds are done, tells the walk how much to take.
        if let Some((moved, ms)) = self.walked.take() {
            self.history.note_cost(moved, ms + self.stats.finish_ms);
        }
        let update = self.history.update(&mut self.mesh, &mut self.dirty);
        if update.moved {
            if self.history.busy() {
                self.walked = Some((self.dirty.moved.len(), started.elapsed().as_secs_f32() * 1000.0));
            }
            // A step that wrote triangles leaves its free slots where the page lists can be mended; one that only moved points leaves them be.
            if !self.dirty.tri_slots.is_empty() {
                self.dyntopo.topo.patch(&self.mesh, &self.dirty.tri_slots, &self.dirty.moved);
            }
            self.files.changed();
        }
        if let Some(built) = update.rebuilt {
            self.install_built(*built);
            self.files.changed();
        }
        if update.more {
            ctx.request_repaint();
        }
        self.stats.undo_ms += started.elapsed().as_secs_f32() * 1000.0;
    }

    /// A mesh the worker rebuilt for a topology step takes the model's place, as a new sphere or an opened file does.
    fn install_built(&mut self, built: Built) {
        self.mesh = built.mesh;
        self.files.pos_cache = built.pos_cache;
        self.files.mask_cache = PageCache::default();
        self.level = 0;
        self.mesh_new = true;
        self.stream_new = true;
        self.dirty.begin(self.mesh.pos.len());
        self.active = None;
        self.mask_tools.reset();
    }

    /// The Undo and Redo buttons. Hovering says how much memory the steps hold, and a right click sets how much they may.
    pub(super) fn undo_buttons(&mut self, ui: &mut egui::Ui) {
        let s = self.history.stats();
        let held = format!("{} steps held, {} of {}", s.undo + s.redo, history::size_text(s.used), history::size_text(s.budget));
        let undo = ui.add_enabled(self.history.can_undo(), egui::Button::new("Undo")).on_hover_text(format!("Ctrl+Z\n{held}\nRight-click to change how much memory undo may use"));
        let redo = ui.add_enabled(self.history.can_redo(), egui::Button::new("Redo")).on_hover_text("Ctrl+Shift+Z");
        if undo.clicked() {
            self.undo(false);
        }
        if redo.clicked() {
            self.undo(true);
        }
        for r in [&undo, &redo] {
            r.context_menu(|ui| self.undo_memory_menu(ui));
        }
    }

    fn undo_memory_menu(&mut self, ui: &mut egui::Ui) {
        let s = self.history.stats();
        ui.label(format!("Undo may use up to {}", history::size_text(s.budget)));
        ui.label(egui::RichText::new(format!("{} used by {} steps", history::size_text(s.used), s.undo + s.redo)).color(crate::theme::pal().text_3));
        if s.dropped > 0 {
            ui.label(egui::RichText::new(format!("{} older steps let go to stay inside it", s.dropped)).color(crate::theme::pal().text_3));
        }
        ui.separator();
        let mut pick = None;
        let auto = history::automatic_budget(history::machine_memory());
        if ui.selectable_label(self.undo_settings.budget_mb.is_none(), format!("Automatic ({})", history::size_text(auto as usize))).on_hover_text("An eighth of this machine's memory, between 512 MB and 4 GB").clicked() {
            pick = Some(None);
        }
        for mb in CHOICES {
            if ui.selectable_label(self.undo_settings.budget_mb == Some(mb), history::size_text((mb * MB) as usize)).clicked() {
                pick = Some(Some(mb));
            }
        }
        if let Some(choice) = pick {
            self.undo_settings.budget_mb = choice;
            self.undo_settings.save();
            self.history.set_budget(self.undo_settings.budget());
            ui.close();
        }
    }

    /// The line for the corner of the view.
    pub(super) fn undo_line(&self) -> String {
        let s = self.history.stats();
        let busy = if self.history.rebuilding() { " (rebuilding the model)" } else { "" };
        format!("undo {} of {}, {} steps{busy}", history::size_text(s.used), history::size_text(s.budget), s.undo)
    }
}
