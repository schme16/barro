//! Undo and redo in the window: asking for them, collecting what the history worker finished,
//! swapping a rebuilt mesh in, and the quiet account of the memory they hold.

use crate::theme::ContextMenus as _;
use std::time::Instant;

use super::BarroApp;
use crate::keymap::Action;
use crate::history::{self, Built, MB};
use crate::journal::{self, Mark};

/// The sizes the menu offers, in megabytes.
const CHOICES: [u64; 7] = [256, 512, 1024, 2048, 4096, 8192, 16384];

impl BarroApp {
    /// Once a frame, after the keys were read and before the view is drawn.
    pub(super) fn history_frame(&mut self, ctx: &egui::Context) {
        let started = Instant::now();
        // The History brush's pin is unpacked while the brush is in hand, and let go of when it isn't.
        let _ = self.history.pin_points(self.tool == crate::brush::Tool::History, &self.mesh);
        // What the last frame's walk cost to finish, now that its normals and bounds are done, tells the walk how much to take.
        self.frame_clock.tick(started);
        if let Some((moved, ms)) = self.walked.take() {
            self.history.note_cost(moved, ms + self.stats.finish_ms + self.stats.upload_ms);
            // And how long the frame is and what it spent beside the walk say how much of it the walk may have. (The bench waits for the
            // card inside the frame to time it, which the window doesn't; that wait isn't the frame's work.)
            if let Some(interval) = self.frame_clock.interval_ms() {
                self.history.note_frame(interval, self.stats.work_ms - self.stats.draw_ms - ms - self.stats.finish_ms - self.stats.upload_ms);
            }
        }
        // The scene's undo notes what last frame did (a new step, a new pick), then carries out a press of Undo or Redo, one a frame,
        // when the model is free; the window keeps drawing until they have all gone in.
        // A joint edit let go of goes into the history before the journal looks for new steps.
        self.skel_edit_settle(ctx);
        let pick = self.pick_now();
        self.objs.journal.watch(self.objs.current().id, self.history.newest(), pick);
        // The settings and the curves' points are noted the same way, each change one step, with the view it was made in.
        self.timeline_watch(ctx);
        self.scene_watch(ctx);
        if let Some(redo) = self.objs.journal.pressed() {
            if self.undo_free() && self.history.ready() {
                self.journal_press(ctx, redo);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
        // Presses of undo that came while the model was busy go in now it isn't, and the window keeps drawing until they have.
        if self.history.held() > 0 {
            if self.undo_free() {
                self.history.release();
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
        }
        // The points are still working themselves out from a change to the layers: the next step (an xor of what the points were) waits for them.
        if self.layers.busy() {
            ctx.request_repaint();
            return;
        }
        let update = self.history.update(&mut self.mesh, &mut self.dirty);
        self.carry_out_place();
        // Undo or redo of a pose by bones moved points the bones moved; anything else it walked over was sculpted.
        if update.moved && self.dirty.skel.is_empty() && !self.dirty.moved.is_empty() {
            let moved = std::mem::take(&mut self.dirty.moved);
            self.skel_sculpted(&moved);
            self.dirty.moved = moved;
        }
        // A rig coming back goes in before the joints' own steps (a redo of Rig it, then of the poses after it), one going away after them.
        self.carry_out_rig(true);
        self.carry_out_skeleton();
        self.carry_out_rig(false);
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
        let walked = update.moved || update.rebuilt.is_some();
        if let Some(built) = update.rebuilt {
            self.install_built(*built);
            self.files.changed();
        }
        if update.more {
            ctx.request_repaint();
        }
        // What a step walked over put back (a layer's edit puts the layer in hand back) isn't a change to note.
        if walked {
            self.timeline_saw();
        }
        // A split's new object goes and comes with its step, in the frame the step lands.
        let moved = self.splits.sync(&mut self.objs, &self.history);
        if moved.any() {
            self.objs.normalise();
            if let Some(r) = &mut self.renderer {
                for id in &moved.taken {
                    r.forget(*id);
                }
            }
            self.drawn = None;
            self.files.changed();
        }
        // Every object's undo draws on the one budget.
        let budget = self.history.stats().budget;
        history::share_budget(budget, &mut self.histories_mut());
        self.stats.undo_ms += started.elapsed().as_secs_f32() * 1000.0;
    }

    /// Which object is in hand and which are picked in the panel, for the scene's undo.
    pub(super) fn pick_now(&self) -> journal::Pick {
        let mut selected = self.objs.selected.clone();
        selected.sort_unstable();
        journal::Pick { active: self.objs.current().id, selected }
    }

    /// Whether the scene's undo (or redo) has anything to do.
    pub(super) fn can_undo(&self, redo: bool) -> bool {
        self.objs.journal.can(redo) || if redo { self.history.can_redo() } else { self.history.can_undo() }
    }

    /// Carries out one press of the scene's Undo (or Redo): the newest mark, passing over any that can't be any more (its
    /// object gone, or its step let go or already walked past in the History panel). The press waits while another object
    /// can't be taken in hand yet.
    fn journal_press(&mut self, ctx: &egui::Context, redo: bool) {
        self.journal_carry(redo);
        // Whatever it put back (settings, the curve, the tool) is the undo's doing, not a change of its own.
        self.timeline_saw();
        // The view goes back to where it was when the mark was made (never a step itself).
        if let Some(view) = self.objs.journal.take_carried()
            && view != self.cam.pose()
        {
            self.cam.recall(view, ctx.input(|i| i.time));
            ctx.request_repaint();
        }
    }

    fn journal_carry(&mut self, redo: bool) {
        loop {
            let Some(mark) = self.objs.journal.take(redo) else {
                // Nothing the journal saw: the object in hand's own history, as it was before there was a journal.
                self.objs.journal.done_press();
                if (if redo { self.history.can_redo() } else { self.history.can_undo() }) && self.editable() {
                    self.history.request(redo);
                }
                return;
            };
            match &mark {
                Mark::Added { objects, before } => {
                    if redo {
                        // Those still held come back where they were, the first taken in hand once the card has it.
                        let back: Vec<u64> = objects.iter().copied().filter(|id| self.unhold_object(*id)).collect();
                        let Some(first) = back.first().copied() else { continue };
                        self.pending = Some(first);
                        self.objs.journal.expect(self.pending);
                    } else {
                        // They go out and are held; the pick goes back to what it was before they came.
                        let here: Vec<u64> = objects.iter().copied().filter(|id| self.objs.index_of(*id).is_some()).collect();
                        if here.is_empty() || here.len() >= self.objs.len() {
                            continue;
                        }
                        if self.switch_blocked().is_some() {
                            self.objs.journal.keep(redo, mark);
                            return;
                        }
                        if here.contains(&self.objs.current().id)
                            && let Some(i) = self.objs.index_of(before.active).or_else(|| (0..self.objs.len()).find(|&i| !here.contains(&self.objs.list[i].id)))
                            && !self.activate(i)
                        {
                            self.objs.journal.keep(redo, mark);
                            self.objs.journal.done_press();
                            return;
                        }
                        for id in &here {
                            self.hold_object(*id, false);
                        }
                        self.objs.selected = before.selected.iter().copied().filter(|id| self.objs.index_of(*id).is_some()).collect();
                    }
                    // An object a curve became goes back to being the curve, in hand to edit, and comes back as clay with a redo (and goes
                    // on to its join, so one press does both).
                    if redo {
                        self.curve_remake(objects);
                        if let Some((owner, object)) = self.curve_made_joined()
                            && objects.contains(&object)
                            && matches!(self.objs.journal.next(true), Some(Mark::Step { object: o, .. }) if *o == owner)
                        {
                            self.objs.journal.press(true);
                        }
                    } else {
                        self.curve_unmake(objects);
                    }
                    self.objs.journal.went(redo, mark);
                    self.objs.journal.saw(self.pick_now());
                    self.objs.journal.done_press();
                    return;
                }
                Mark::Removed { object, before } => {
                    if redo {
                        if self.objs.index_of(*object).is_none() || self.objs.len() < 2 {
                            continue;
                        }
                        if self.switch_blocked().is_some() {
                            self.objs.journal.keep(redo, mark);
                            return;
                        }
                        if !self.hold_object(*object, true) {
                            self.objs.journal.keep(redo, mark);
                            self.objs.journal.done_press();
                            return;
                        }
                    } else {
                        if !self.unhold_object(*object) {
                            continue;
                        }
                        // Taken in hand again only if it was the one in hand.
                        if before.active != *object {
                            self.pending = None;
                            self.objs.journal.expect(None);
                        }
                        self.objs.selected = before.selected.iter().copied().filter(|id| self.objs.index_of(*id).is_some()).collect();
                    }
                    self.objs.journal.went(redo, mark);
                    self.objs.journal.saw(self.pick_now());
                    self.objs.journal.done_press();
                    return;
                }
                Mark::Looks { changes } => {
                    self.scene_looks(changes, redo);
                    self.objs.journal.went(redo, mark);
                    self.objs.journal.done_press();
                    return;
                }
                Mark::Swap { key, .. } => {
                    if !self.scene_swap(*key) {
                        continue;
                    }
                    self.objs.journal.went(redo, mark);
                    self.objs.journal.done_press();
                    return;
                }
                Mark::Settings { before, after } => {
                    self.working_put(if redo { after } else { before });
                    self.objs.journal.went(redo, mark);
                    self.objs.journal.done_press();
                    return;
                }
                _ => {}
            }
            let object = match &mark {
                Mark::Step { object, .. } => *object,
                Mark::Pick { from, to } => if redo { to.active } else { from.active },
                Mark::Curve { owner, .. } => *owner,
                Mark::Added { .. } | Mark::Removed { .. } | Mark::Looks { .. } | Mark::Swap { .. } | Mark::Settings { .. } => unreachable!("carried out above"),
            };
            let Some(i) = self.objs.index_of(object) else { continue };
            if let Mark::Step { step, .. } = &mark {
                let history = if i == self.objs.active { &self.history } else { &self.objs.list[i].parked.as_ref().expect("an object that isn't active is parked").history };
                if history.place(*step) != if redo { history::Place::Undone } else { history::Place::Done } {
                    continue;
                }
            }
            if i != self.objs.active {
                if self.switch_blocked().is_some() {
                    self.objs.journal.keep(redo, mark);
                    return;
                }
                if !self.activate(i) {
                    self.objs.journal.keep(redo, mark);
                    self.objs.journal.done_press();
                    return;
                }
            }
            match &mark {
                Mark::Pick { from, to } => {
                    let want = if redo { to } else { from };
                    self.objs.selected = want.selected.iter().copied().filter(|id| self.objs.index_of(*id).is_some()).collect();
                }
                Mark::Step { step, .. } => {
                    // A locked or hidden object says why and keeps its step.
                    if !self.editable() {
                        self.objs.journal.keep(redo, mark);
                        self.objs.journal.done_press();
                        self.objs.journal.saw(self.pick_now());
                        return;
                    }
                    self.history.walk_over(*step, redo);
                    // The join of an object a curve became: undo goes on to take the object out, back to the curve.
                    if !redo
                        && let Some((owner, made)) = self.curve_made_joined()
                        && owner == object
                        && matches!(self.objs.journal.next(false), Some(Mark::Added { objects, .. }) if objects.contains(&made))
                    {
                        self.objs.journal.press(false);
                    }
                }
                Mark::Curve { kind, owner, before, after } => self.curve_put(*kind, *owner, if redo { after } else { before }),
                Mark::Added { .. } | Mark::Removed { .. } | Mark::Looks { .. } | Mark::Swap { .. } | Mark::Settings { .. } => unreachable!("carried out above"),
            }
            self.objs.journal.went(redo, mark);
            self.objs.journal.saw(self.pick_now());
            self.objs.journal.done_press();
            return;
        }
    }

    /// A mesh the worker rebuilt for a topology step takes the model's place, as a new sphere or an opened file does.
    fn install_built(&mut self, built: Built) {
        self.level = 0;
        self.install_mesh(built.mesh, built.pos_cache, true, false);
    }

    /// Every history there is: the active object's, the parked objects', the deleted one's (it can come back) and the pieces held away by an undone split.
    fn histories_mut(&mut self) -> Vec<&mut history::History> {
        let parked = self.objs.list.iter_mut().filter_map(|o| o.parked.as_mut()).chain(self.objs.trash.iter_mut().filter_map(|d| d.object.parked.as_mut()));
        std::iter::once(&mut self.history).chain(parked.map(|s| &mut s.history)).chain(self.splits.histories_mut()).collect()
    }

    /// What every object's undo holds together, against the one budget.
    pub(super) fn undo_stats(&self) -> history::Stats {
        let parked = self.objs.list.iter().filter_map(|o| o.parked.as_ref()).chain(self.objs.trash.iter().filter_map(|d| d.object.parked.as_ref()));
        history::Stats::total(std::iter::once(&self.history).chain(parked.map(|s| &s.history)).chain(self.splits.histories()).map(|h| h.stats()))
    }

    /// The most memory undo may use, for all the objects together.
    fn set_undo_budget(&mut self, bytes: usize) {
        for h in self.histories_mut() {
            h.set_budget(bytes);
        }
    }

    /// The Undo and Redo buttons. Hovering says how much memory the steps hold, and a right click sets how much they may.
    pub(super) fn undo_buttons(&mut self, ui: &mut egui::Ui) {
        let s = self.undo_stats();
        let across = if self.objs.many() { format!(" across {} objects", self.objs.len()) } else { String::new() };
        let held = format!("{} steps held{across}, {} of {}", s.undo + s.redo, history::size_text(s.used), history::size_text(s.budget));
        let undo = ui.add_enabled(self.can_undo(false), egui::Button::new("Undo")).on_hover_text(format!("{}\n{held}\nRight-click to change how much memory undo may use", crate::keymap::hints(Action::Undo)));
        let redo = ui.add_enabled(self.can_undo(true), egui::Button::new("Redo")).on_hover_text(crate::keymap::hints(Action::Redo));
        if undo.clicked() {
            self.undo(false);
        }
        if redo.clicked() {
            self.undo(true);
        }
        for r in [&undo, &redo] {
            r.context_menu_padded(|ui| self.undo_memory_menu(ui));
        }
    }

    fn undo_memory_menu(&mut self, ui: &mut egui::Ui) {
        let s = self.undo_stats();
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
            self.set_undo_budget(self.undo_settings.budget());
            ui.close();
        }
    }

    /// The line for the corner of the view.
    pub(super) fn undo_line(&self) -> String {
        let s = self.undo_stats();
        let busy = if self.history.rebuilding() { " (rebuilding the model)" } else { "" };
        format!("undo {} of {}, {} steps{busy}", history::size_text(s.used), history::size_text(s.budget), s.undo)
    }
}
