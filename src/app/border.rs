//! The window's side of polishing or creasing along a face set's border (`setborder.rs`): the panel the **Polish border...** and
//! **Crease border...** entries of the Face sets menu open, and the live preview under it.
//!
//! The preview is the clay itself: the border's moves are laid on the model as the sliders ask, and taken off again (each point goes
//! back to where it was) before the next are laid, so a slider moves the line a few thousand points at a time and nothing waits.
//! While the panel is open the brushes and the other operations hold still (the sets' `busy`), so what is on the clay is only the
//! preview. **Apply** keeps it as one undo step, **Cancel** puts every point back. Where a symmetry is on, the mirror image of the
//! border is worked the same way.

use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, OnceLock};

use egui::{Align2, Context, RichText};
use glam::Vec3;

use super::BarroApp;
use crate::brush::Step;
use crate::setborder::{self, Border, Clay, Mode, Params};
use crate::theme::{self, pal};

/// How many points of the model are copied for the worker in a frame (about 1 ms at 5 million triangles).
const READ_PER_FRAME: usize = 100_000;
/// How many points of a preview are laid or let go in a frame (the card's normals and upload follow them, so this is what a frame pays).
const LAY_PER_FRAME: usize = 5_000;

/// The threads the preview's work runs on: a few of them, so the window's own thread always has a core.
fn pool() -> &'static rayon::ThreadPool {
    static POOL: OnceLock<rayon::ThreadPool> = OnceLock::new();
    POOL.get_or_init(|| rayon::ThreadPoolBuilder::new().num_threads((std::thread::available_parallelism().map_or(4, |n| n.get()) / 4).max(2)).thread_name(|i| format!("border {i}")).build().expect("the border's threads couldn't start"))
}

/// What a worker found for one setting of the sliders: the points to move and by how much (sorted by point), how long it took (ms).
struct Found {
    moves: Vec<(u32, Vec3)>,
    /// The points the last preview moved that this one leaves where they were.
    release: Vec<u32>,
    ms: f32,
}

/// A preview being put on the clay a slice a frame: the new moves, then the points the last preview moved that this one doesn't.
struct Laying {
    moves: Vec<(u32, Vec3)>,
    at: usize,
    release: Vec<u32>,
    freed: usize,
    with: (Params, String),
    ms: f32,
}

pub struct Tool {
    pub open: bool,
    pub mode: Mode,
    /// 0 to 1.
    pub strength: f32,
    /// Across, as a share of the model's radius (so it means the same on any model).
    pub width: f32,
    pub raise: bool,
    set: u16,
    /// The model as it stood when the panel opened, being copied a slice a frame, then shared with the workers.
    reading: Option<Clay>,
    clay: Option<Arc<Clay>>,
    /// The border being found on a worker, then the border.
    finding: Option<Receiver<Border>>,
    border: Option<Arc<Border>>,
    /// The points the preview has moved (sorted), and the settings that put them there; the moves themselves are the clay's own points
    /// plus a delta each (`on_clay`).
    on_clay: Vec<(u32, Vec3)>,
    laid_with: Option<(Params, String)>,
    /// A worker's job in flight and the settings it was asked for.
    job: Option<(Receiver<Found>, (Params, String))>,
    laying: Option<Laying>,
    radius: f32,
    /// How many points the preview moved, and how long the worker took to find them (ms).
    pub moved: usize,
    pub ms: f32,
    ids: Option<egui::Id>,
}

impl Default for Tool {
    fn default() -> Tool {
        Tool { open: false, mode: Mode::Polish, strength: 0.8, width: 0.02, raise: false, set: 0, reading: None, clay: None, finding: None, border: None, on_clay: Vec::new(), laid_with: None, job: None, laying: None, radius: 1.0, moved: 0, ms: 0.0, ids: None }
    }
}

impl Tool {
    /// Forgets everything (a new or opened model: the clay the preview was on is gone).
    pub fn reset(&mut self) {
        self.open = false;
        self.clear();
    }

    fn clear(&mut self) {
        self.reading = None;
        self.clay = None;
        self.finding = None;
        self.border = None;
        self.on_clay.clear();
        self.laid_with = None;
        self.job = None;
        self.laying = None;
        self.moved = 0;
    }

    fn params(&self) -> Params {
        Params { mode: self.mode, strength: self.strength, width: self.width * self.radius, raise: self.raise }
    }

    /// Whether the panel has put the sliders' preview on the clay (for the bench: the settings are what it was asked for last).
    pub(super) fn settled_for_bench(&self) -> bool {
        self.settled() && self.laid_with.as_ref().is_some_and(|w| w.0 == self.params())
    }

    /// Whether the preview on the clay is the one the sliders ask for, and nothing is on its way.
    fn settled(&self) -> bool {
        self.border.is_some() && self.job.is_none() && self.laying.is_none()
    }
}

impl BarroApp {
    /// Opens the panel for the current set's border, in `mode` (the sliders keep what they were). The model is copied a slice a frame,
    /// and the border found and every preview worked out on a worker, so a slider never holds a frame.
    pub(super) fn border_open(&mut self, mode: Mode) {
        let set = self.sets.current;
        let b = &mut self.sets.border;
        b.clear();
        b.mode = mode;
        b.set = set;
        b.radius = self.mesh.bounds().radius().max(1e-6);
        b.reading = Some(Clay::begin(&self.mesh));
        b.open = true;
        if mode == Mode::Crease && b.width < 0.01 {
            b.width = 0.03;
        }
    }

    /// What the symmetry is, in a word, or nothing when it's off (the preview is laid again when it changes).
    fn sym_key(&self) -> String {
        if self.sym.is_on() { self.sym.label() } else { String::new() }
    }

    /// Puts a point back where the copy of the clay has it.
    fn border_restore(&mut self, v: u32) {
        if let Some(clay) = &self.sets.border.clay {
            self.mesh.pos[v as usize] = clay.pos[v as usize];
            self.dirty.note(v);
        }
    }

    /// Keeps what's laid on the clay as one undo step and puts the panel away.
    fn border_keep(&mut self) {
        let b = &mut self.sets.border;
        let name = if b.mode == Mode::Polish { "Polish set border" } else { "Crease set border" };
        let (laid, clay) = (std::mem::take(&mut b.on_clay), b.clay.take());
        b.open = false;
        b.clear();
        let Some(clay) = clay else { return };
        if laid.is_empty() {
            return;
        }
        let step = Step { verts: laid.iter().map(|m| m.0).collect(), pos: laid.iter().map(|m| clay.pos[m.0 as usize]).collect(), ..Step::default() };
        self.history.push(step, &self.mesh);
        self.history.label(name);
        self.files.changed();
    }

    /// Puts the clay back as it was and the panel away.
    pub(super) fn border_cancel(&mut self) {
        if !self.sets.border.open {
            return;
        }
        // What the last preview moved, and the part of the next one already laid.
        let mut back: Vec<u32> = self.sets.border.on_clay.iter().map(|m| m.0).collect();
        if let Some(l) = &self.sets.border.laying {
            back.extend(l.moves[..l.at].iter().map(|m| m.0));
        }
        for v in back {
            self.border_restore(v);
        }
        self.sets.border.open = false;
        self.sets.border.clear();
    }

    /// Asks a worker for the preview the sliders want now.
    fn border_ask(&mut self, ctx: &Context, wanted: (Params, String)) {
        let b = &mut self.sets.border;
        let (Some(clay), Some(border)) = (b.clay.clone(), b.border.clone()) else { return };
        let copies = if wanted.1.is_empty() { Vec::new() } else { self.sym.copies_in(self.object) };
        let (tx, rx) = channel();
        let (params, ctx2) = (wanted.0, ctx.clone());
        let before: Vec<u32> = b.on_clay.iter().map(|m| m.0).collect();
        std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let moves = pool().install(|| {
                let mut moves = setborder::moves(&clay, &border, &params);
                if !copies.is_empty() {
                    let extra = setborder::mirrored(&clay, &moves, &copies);
                    moves.extend(extra);
                    moves.sort_unstable_by_key(|m| m.0);
                }
                moves
            });
            // Both lists are in order of point, so what's in the old one only is found in one pass.
            let mut release = Vec::new();
            let mut at = 0;
            for &v in &before {
                while at < moves.len() && moves[at].0 < v {
                    at += 1;
                }
                if moves.get(at).is_none_or(|m| m.0 != v) {
                    release.push(v);
                }
            }
            let _ = tx.send(Found { moves, release, ms: started.elapsed().as_secs_f32() * 1000.0 });
            ctx2.request_repaint();
        });
        b.job = Some((rx, wanted));
    }

    /// Once a frame: copies the model a slice, takes what the workers have found and lays it a slice, asks for the next preview when a
    /// slider moved, and draws the panel. Nothing here costs more than a stroke's frame does.
    pub(super) fn border_frame(&mut self, ctx: &Context) {
        if !self.sets.border.open {
            return;
        }
        let b = &mut self.sets.border;
        if let Some(mut clay) = b.reading.take() {
            if clay.read(&self.mesh, READ_PER_FRAME) {
                let (clay, set, ctx2) = (Arc::new(clay), b.set, ctx.clone());
                let (tx, rx) = channel();
                let shared = clay.clone();
                std::thread::spawn(move || {
                    let border = pool().install(|| Border::of(&shared, set));
                    let _ = tx.send(border);
                    ctx2.request_repaint();
                });
                b.clay = Some(clay);
                b.finding = Some(rx);
            } else {
                b.reading = Some(clay);
            }
            ctx.request_repaint();
        }
        if let Some(rx) = &b.finding {
            match rx.try_recv() {
                Ok(border) => {
                    b.border = Some(Arc::new(border));
                    b.finding = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => b.finding = None,
            }
        }
        // What a worker has found goes on the clay a slice a frame, in the place of what the last preview moved.
        if let Some((rx, with)) = &b.job {
            match rx.try_recv() {
                Ok(found) => {
                    b.laying = Some(Laying { moves: found.moves, at: 0, release: found.release, freed: 0, with: with.clone(), ms: found.ms });
                    b.job = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => b.job = None,
            }
        }
        if let Some(mut l) = self.sets.border.laying.take() {
            let mut budget = LAY_PER_FRAME;
            while budget > 0 && l.at < l.moves.len() {
                let (v, d) = l.moves[l.at];
                l.at += 1;
                budget -= 1;
                if let Some(clay) = &self.sets.border.clay {
                    self.mesh.pos[v as usize] = clay.pos[v as usize] + d;
                    self.dirty.note(v);
                }
            }
            while budget > 0 && l.at >= l.moves.len() && l.freed < l.release.len() {
                self.border_restore(l.release[l.freed]);
                l.freed += 1;
                budget -= 1;
            }
            if l.at >= l.moves.len() && l.freed >= l.release.len() {
                let b = &mut self.sets.border;
                b.moved = l.moves.len();
                b.ms = l.ms;
                b.on_clay = l.moves;
                b.laid_with = Some(l.with);
            } else {
                self.sets.border.laying = Some(l);
            }
            ctx.request_repaint();
        }
        let b = &self.sets.border;
        if b.border.is_some() && b.job.is_none() {
            let wanted = (b.params(), self.sym_key());
            let current = b.laying.as_ref().map(|l| &l.with).or(b.laid_with.as_ref());
            if current != Some(&wanted) && b.laying.is_none() {
                self.border_ask(ctx, wanted);
            }
        }
        if self.sets.border.job.is_some() || self.sets.border.finding.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
        self.border_ui(ctx);
    }

    fn border_ui(&mut self, ctx: &Context) {
        let p = pal();
        let id = *self.sets.border.ids.get_or_insert_with(|| egui::Id::unique("set border panel"));
        let (mut keep, mut cancel) = (false, false);
        let mut open = true;
        let title = if self.sets.border.mode == Mode::Polish { "Polish the set's border" } else { "Crease the set's border" };
        let mirrored = self.sym.is_on();
        let wanted = (self.sets.border.params(), self.sym_key());
        egui::Window::new(title).id(id).open(&mut open).collapsible(false).resizable(false).anchor(Align2::RIGHT_TOP, [-16.0 - crate::layout::right_in(ctx), 190.0]).show(ctx, |ui| {
            ui.set_width(300.0);
            let b = &mut self.sets.border;
            let empty = b.border.as_ref().is_some_and(|x| x.is_empty());
            let settled = b.settled() && b.laid_with.as_ref() == Some(&wanted);
            let text = if b.mode == Mode::Polish { "Eases the zigzag of the border into a smooth line along the surface, each side keeping its shape." } else { "Cuts the border into the clay as a groove, as the Crease brush would along it." };
            ui.label(RichText::new(text).size(11.5).color(p.text_3));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut b.mode, Mode::Polish, "Polish").on_hover_text("Ease the line of the border");
                ui.selectable_value(&mut b.mode, Mode::Crease, "Crease").on_hover_text("Cut a groove along the border");
            });
            ui.add_space(4.0);
            egui::Grid::new("set border grid").num_columns(3).spacing([8.0, 6.0]).show(ui, |ui| {
                ui.label(RichText::new("Strength").color(p.text_2));
                ui.add(egui::Slider::new(&mut b.strength, 0.0..=1.0).show_value(false)).on_hover_text(if b.mode == Mode::Polish { "How far the line is eased: low goes a little way, full gives a smooth curve" } else { "How deep the groove is, up to half its width" });
                ui.label(RichText::new(format!("{:.0}%", b.strength * 100.0)).font(theme::mono(12.0)).color(p.text));
                ui.end_row();
                ui.label(RichText::new("Width").color(p.text_2));
                ui.add(egui::Slider::new(&mut b.width, 0.002..=0.2).logarithmic(true).show_value(false)).on_hover_text(if b.mode == Mode::Polish { "How far from the border the clay is taken along with it, fading out, in the model's own units" } else { "How wide the groove is across, in the model's own units" });
                ui.label(RichText::new(format!("{:.3}", b.width * b.radius)).font(theme::mono(12.0)).color(p.text));
                ui.end_row();
            });
            if b.mode == Mode::Crease {
                ui.checkbox(&mut b.raise, "Raise a ridge instead").on_hover_text("Stand the line up out of the clay instead of cutting it in");
            }
            ui.add_space(6.0);
            let line = if b.reading.is_some() {
                "Reading the clay...".to_string()
            } else if b.border.is_none() {
                "Finding the border...".to_string()
            } else if empty {
                "This set has no border: it meets nothing else".to_string()
            } else {
                format!("{} points along the border, {} moved{}{}", b.border.as_ref().map_or(0, |x| x.verts.len()), b.moved, if mirrored { " (mirrored too)" } else { "" }, if settled { "" } else { ", working..." })
            };
            ui.label(RichText::new(line).color(p.text_2));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                keep = ui.add_enabled(settled && b.moved > 0, egui::Button::new("Apply")).on_hover_text("Keep it, as one undo step").clicked();
                cancel = ui.button("Cancel").on_hover_text("Put every point back and go back to sculpting").clicked();
            });
        });
        if keep {
            self.border_keep();
        } else if cancel || !open {
            self.border_cancel();
        }
    }
}
