//! The Tips and stamps library in the window, and the Stamp brush's stroke: pressing lays a stamp at the ring's size, dragging out from
//! where you pressed sizes and turns it (ZBrush's DragRect), and cutting a stamp from the model. The maths is in `vdm.rs`, the library in
//! `tips.rs`, the panel in `tipspanel.rs`; the stamp itself goes through the shared dab path (`Stroke::restamp`), so symmetry, the mask and undo work as for any brush.

use std::sync::Arc;

use egui::{Context, Pos2, Rect, Stroke as Line, Vec2};
use glam::Vec3;

use super::BarroApp;
use crate::brush::{Dab, Tool};
use crate::tipspanel::{Act, TipsPanel};
use crate::tips::Kind;
use crate::vdm::{Gathered, MODEL_SIDE, Patch, Vdm};

/// How far, in points, the pointer must go from where it pressed before the stamp is being dragged out (a click's shake isn't).
const DRAG_FROM: f32 = 6.0;

/// A stamp being laid: where, how big at the press, and what the drag has made of it.
pub struct StampDrag {
    centre: Vec3,
    /// The ring's size at the press, in the world: what a press with no drag lays.
    base: f32,
    radius: f32,
    from: Pos2,
    /// How hard the pen pressed as it began.
    strength: f32,
    along: Option<Vec3>,
    /// The depth the drag's pixels are measured at.
    per_point: f32,
    /// What has been laid (or is being laid): its size, turn and whether it presses in. The stamp is laid again when the drag has moved on from it.
    laid: Option<(f32, Option<Vec3>, bool)>,
    /// How many lays have begun (the first has the points under it split, with dynamic topology).
    lays: u32,
    /// The pointer has let go: what is left is to lay the stamp as it ended up (and split the points under it, with dynamic topology), then end the stroke.
    released: bool,
}

/// A stamp being cut: what it is to be called, the square it is cut from now, the best cut so far (and how high it stands, in the model's units), and how many times the square has grown.
struct CutRun {
    name: String,
    patch: Patch,
    kept: Option<(Vdm, f32)>,
    grown: u8,
}

/// A square that cut something is cut again this much bigger (round the middle of what stood out of it) until the feature stops getting taller, at most this many times:
/// a ring that took in only part of a horn grows to take in the rest, and one that took in all of it is seen to have, and stays.
const GROW_BY: f32 = 1.6;
const GROW_TIMES: u8 = 3;
/// A bigger square whose feature stands no more than this much taller than the smaller one's has the same feature in it.
const GROW_SAME: f32 = 1.1;

/// How a stamp laid over several frames is paced: the milliseconds its last slice took, and how many times that a frame cost.
#[derive(Default)]
pub struct StampPace {
    last_ms: Option<f32>,
    cost: Option<f32>,
}

/// Pages a slice of a stamp's lay goes over at a time (a few, so the pool has something to share and a slice still ends soon after its time is spent).
const SLICE_PAGES: usize = 8;
/// What a frame has for a stamp laid over several frames, at least and at most: the slice's pages are changed, normalled, refitted, sent and drawn, which
/// costs the frame about three times the slice, so a slice of a millisecond and a half leaves the frame inside 8.
const SLICE_MIN_MS: f32 = 1.5;
const SLICE_MAX_MS: f32 = 3.0;

/// What the library and the Stamp brush keep in the window.
pub struct TipsState {
    pub panel: TipsPanel,
    /// The stamp the Stamp brush lays, read from the library.
    pub stamp: Option<(String, Arc<Vdm>)>,
    pub drag: Option<StampDrag>,
    /// A square of the model is being picked to keep as a stamp.
    pub cutting: bool,
    /// A stamp being cut on a worker (the smoothing of a fine patch takes longer than a frame), and what it is to be called.
    job: Option<(std::sync::mpsc::Receiver<Option<Vdm>>, CutRun)>,
    pub pace: StampPace,
}

impl TipsState {
    pub fn new(bench: bool) -> TipsState {
        // A bench is the same on any machine: nothing from the config folder.
        let lib = if bench { crate::tips::Library::in_dir(None) } else { crate::tips::Library::load() };
        let mut panel = TipsPanel::new(lib);
        let stamp = panel.lib.stamp.clone().and_then(|id| panel.lib.stamp_data(&id).ok().map(|d| (id, d)));
        if stamp.is_none() {
            panel.lib.stamp = None;
        }
        let mut state = TipsState { panel, stamp, drag: None, cutting: false, job: None, pace: StampPace::default() };
        // BARRO_STAMP=<name> picks a stamp from the library (the benches and captures use it; it is not saved).
        if let Ok(want) = std::env::var("BARRO_STAMP") {
            let squash = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
            let found = state.panel.lib.entries.iter().find(|e| e.kind == Kind::Stamp && squash(&e.name) == squash(&want)).map(|e| e.id.clone());
            match found.and_then(|id| state.panel.lib.stamp_data(&id).ok().map(|d| (id, d))) {
                Some(picked) => state.stamp = Some(picked),
                None => log::warn!("BARRO_STAMP: no stamp called {want}"),
            }
        }
        state
    }
}

impl BarroApp {
    /// The panel, and what it asks for.
    pub(super) fn tips_panel(&mut self, ctx: &Context, vp: Rect) {
        let tool = self.tool;
        // Out of compact it hangs from the bar along the top; in compact it is the rail's flyout.
        let lift = 30.0;
        self.tips.panel.place = (!self.screen.dock.compact).then(|| super::toolbar::Drops::under(self.drops.tips));
        let picked = self.shapes.tip_of(tool).map(|t| t.id.clone()).or_else(|| (!tool.takes_tip()).then(|| self.shapes.tip_of(Tool::Draw).map(|t| t.id.clone())).flatten());
        let acts = self.tips.panel.show(ctx, vp, lift, picked.as_ref(), tool.name(), tool.takes_tip(), self.tips.cutting);
        for a in acts {
            self.tips_act(ctx, a);
        }
        self.tips_cut_poll(ctx);
        // Esc gives up picking a square.
        if self.tips.cutting && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.tips.cutting = false;
        }
        self.objpanel.over |= self.tips.panel.over;
    }

    fn tips_act(&mut self, ctx: &Context, act: Act) {
        match act {
            Act::UseTip(id, all) => match crate::shape::Tip::load(id.clone()) {
                Ok(tip) => {
                    let tool = self.tool;
                    self.shapes.put_tip(tool, Some(tip), all);
                    self.tips.panel.note = None;
                }
                Err(e) => self.tips.panel.note = Some(format!("{e:#}")),
            },
            Act::NoTip(all) => self.shapes.put_tip(self.tool, None, all),
            Act::UseStamp(id) => self.use_stamp(&id),
            Act::ImportTip => self.tips.panel.import(Kind::Tip, ctx),
            Act::ImportStamp => self.tips.panel.import(Kind::Stamp, ctx),
            Act::CutStamp => {
                self.tips.cutting = !self.tips.cutting;
                if self.tips.cutting {
                    self.files.say("Click the model where the stamp is, as big as the ring: it keeps what stands out of the surface there. Esc stops");
                }
            }
            Act::ExportStamp(id) => {
                if let Some(said) = self.tips.panel.export_stamp(&id) {
                    self.tips.panel.note = Some(said);
                }
            }
        }
    }

    /// The library's keys (`keymap.rs`): the panel open or folded away, a square of the model picked to keep as a stamp, and a star on the one in hand.
    pub(super) fn tips_keys(&mut self, ctx: &Context) {
        use crate::keymap::Action as Key;
        if self.keys.fired(ctx, Key::TipsLibrary) {
            self.tips_toggle();
        }
        if self.keys.fired(ctx, Key::StampCut) {
            self.tips_act(ctx, Act::CutStamp);
        }
        if self.keys.fired(ctx, Key::StampFavourite) {
            self.tips_favourite();
        }
    }

    /// Opens the panel on what the brush in hand takes (stamps for the Stamp brush, tips for the rest), or folds it away if it is open on that already.
    pub(super) fn tips_toggle(&mut self) {
        let kind = if self.tool == Tool::Stamp { Kind::Stamp } else { Kind::Tip };
        if self.tips.panel.folded || self.tips.panel.kind != kind {
            if kind == Kind::Stamp { self.tips.panel.show_stamps() } else { self.tips.panel.show_tips() }
        } else {
            self.tips.panel.folded = true;
        }
    }

    /// Stars the stamp the Stamp brush lays (or the tip of the brush in hand), or takes its star off.
    fn tips_favourite(&mut self) {
        let lib = &self.tips.panel.lib;
        let id = if self.tool == Tool::Stamp {
            self.tips.stamp.as_ref().map(|(id, _)| id.clone())
        } else {
            self.shapes.tip_of(self.tool).map(|t| t.id.clone()).and_then(|t| lib.entries.iter().find(|e| e.tip_id().as_ref() == Some(&t)).map(|e| e.id.clone()))
        };
        let Some(id) = id else {
            self.files.say(if self.tool == Tool::Stamp { "No stamp in hand to star: pick one in Tips and stamps" } else { "This brush has no library tip to star" });
            return;
        };
        let name = lib.get(&id).map_or_else(|| id.clone(), |e| e.name.clone());
        let starred = !lib.favourites.contains(&id);
        self.tips.panel.lib.toggle_favourite(&id);
        self.files.say(if starred { format!("Starred {name}") } else { format!("Took the star off {name}") });
    }

    /// Makes `id` the stamp the Stamp brush lays, and the Stamp brush the one in hand.
    fn use_stamp(&mut self, id: &str) {
        match self.tips.panel.lib.stamp_data(id) {
            Ok(data) => {
                self.tips.panel.lib.select_stamp(Some(id.to_string()));
                self.tips.stamp = Some((id.to_string(), data));
                self.tips.panel.note = None;
                if self.active.is_none() {
                    self.tool = Tool::Stamp;
                }
            }
            Err(e) => self.tips.panel.note = Some(format!("{e:#}")),
        }
    }

    /// The footprint the ring shows for the Stamp brush.
    pub(super) fn stamp_preview(&self) -> Option<[u8; crate::shape::PREVIEW * crate::shape::PREVIEW]> {
        self.tips.stamp.as_ref().map(|(_, v)| v.preview())
    }

    /// Whether the Stamp brush has something to lay; if not, says where to pick one (and opens the library on the stamps).
    pub(super) fn stamp_ready(&mut self) -> bool {
        if self.tips.stamp.is_some() {
            return true;
        }
        self.tips.panel.show_stamps();
        self.files.say("Pick a stamp first: the Tips and stamps panel is open on them, or cut one from the model");
        false
    }

    /// A stroke with the Stamp brush has begun at `p`: the stamp is to be laid at the ring's size, ready to be dragged out (`stamp_tick` lays it, this frame).
    pub(super) fn stamp_begin(&mut self, _ctx: &Context, rect: Rect, p: Pos2, spot: &crate::strokepath::Spot) {
        let Some((_, data)) = self.tips.stamp.clone() else { return };
        let Some((centre, radius)) = self.dab_site(rect, p, spot) else { return };
        let strength = self.strengths[Tool::Stamp as usize] * spot.pressure;
        let per_point = self.per_point(rect, p);
        let lean = self.lean(spot.tilt);
        if let Some(a) = &mut self.active {
            a.stroke.stamp_with(data);
            a.stroke.set_lean(lean);
        }
        self.tips.pace = StampPace::default();
        self.tips.drag = Some(StampDrag { centre, base: radius, radius, from: p, strength, along: None, per_point, laid: None, lays: 0, released: false });
    }

    /// What the stamp is to be laid as just now.
    fn stamp_want(&self, ctx: &Context) -> Option<((f32, Option<Vec3>, bool), Dab)> {
        let d = self.tips.drag.as_ref()?;
        let invert = self.inverting(ctx);
        Some(((d.radius, d.along, invert), Dab { centre: d.centre, radius: d.radius, strength: d.strength.min(1.0), invert }))
    }

    /// Whether the stamp being laid still has something to do: the lay in hand, a lay of the size and turn the drag has now, or (let go, with dynamic
    /// topology) the points under it to split to the detail.
    fn stamp_pending(&self, ctx: &Context) -> bool {
        let (Some(d), Some(a)) = (&self.tips.drag, &self.active) else { return false };
        let Some((key, dab)) = self.stamp_want(ctx) else { return false };
        a.stroke.stamp_sweeping() || d.laid != Some(key) || (d.released && a.stroke.stamp_splits() && a.stroke.stamp_sweepable() && !a.stroke.stamp_refined(dab))
    }

    /// Every frame while a stamp is being laid: carries the lay in hand on, or begins the next one when the drag has moved on from the last. A stamp as big as
    /// the ball is laid a few pages a frame (so no frame is held up by it, as it was by the whole ball's normals at once), the one the drag ends on taking as
    /// long as it takes while the stroke waits for it; a small one is laid in the frame it is asked in.
    pub(super) fn stamp_tick(&mut self, ctx: &Context) {
        if self.tips.drag.is_none() {
            return;
        }
        if !self.active.as_ref().is_some_and(|a| a.stroke.tool == Tool::Stamp) {
            self.tips.drag = None;
            return;
        }
        let Some((key, dab)) = self.stamp_want(ctx) else { return };
        let (released, laid, lays, along) = {
            let d = self.tips.drag.as_ref().unwrap();
            (d.released, d.laid, d.lays, d.along)
        };
        let a = self.active.as_mut().unwrap();
        if !a.stroke.stamp_sweepable() {
            // Backface masking and the topological walk look at the whole footprint at once: laid in one go, as before.
            if laid != Some(key) {
                a.stroke.stamp_turn(along);
                a.stroke.restamp(&mut self.mesh, dab, &mut self.dirty);
                self.tips.drag.as_mut().unwrap().laid = Some(key);
            }
            return;
        }
        if !a.stroke.stamp_sweeping() {
            let split = a.stroke.stamp_splits() && (lays == 0 || released) && !a.stroke.stamp_refined(dab);
            if laid == Some(key) && !split {
                return;
            }
            a.stroke.stamp_turn(along);
            a.stroke.stamp_sweep_begin(&self.mesh, dab, split);
            let d = self.tips.drag.as_mut().unwrap();
            d.laid = Some(key);
            d.lays += 1;
        }
        let sliced = a.stroke.stamp_sliced(&self.mesh, dab);
        let budget = sliced.then(|| self.stamp_budget());
        let a = self.active.as_mut().unwrap();
        let started = std::time::Instant::now();
        let done = a.stroke.stamp_sweep_step(&mut self.mesh, &mut self.dirty, budget.map(|b| std::time::Duration::from_secs_f32(b / 1000.0)), SLICE_PAGES);
        if sliced {
            self.tips.pace.last_ms = Some(started.elapsed().as_secs_f32() * 1000.0);
        }
        if !done || self.stamp_pending(ctx) {
            ctx.request_repaint();
        }
    }

    /// The milliseconds a slice of the lay may take this frame: what a frame of 8 ms at most can hold, over how many times a slice the whole frame has cost
    /// lately (the pages it changes are sent to the card and drawn), and never more than `SLICE_MAX_MS`.
    fn stamp_budget(&mut self) -> f32 {
        let pace = &mut self.tips.pace;
        let floor = SLICE_MIN_MS;
        match (self.frame_clock.interval_ms(), pace.last_ms.take()) {
            (Some(interval), Some(ms)) if ms > 0.2 => {
                let cost = ((self.stats.work_ms - self.stats.draw_ms) / ms).max(1.0);
                let cost = pace.cost.map_or(cost, |c| c * 0.5 + cost * 0.5);
                pace.cost = Some(cost);
                (crate::frameclock::slice_budget_ms(interval.min(crate::pose::RELEASE_FRAME_MAX_MS), 0.0) / cost).clamp(floor, SLICE_MAX_MS)
            }
            _ => floor,
        }
    }

    /// The pointer has let go while the Stamp brush was down: whether the stroke may end now. It may not while the stamp has pages still to lay (it ends the
    /// frame they are done).
    pub(super) fn stamp_release(&mut self, ctx: &Context) -> bool {
        if !self.active.as_ref().is_some_and(|a| a.stroke.tool == Tool::Stamp) {
            return true;
        }
        let Some(d) = &mut self.tips.drag else { return true };
        if !d.released {
            d.released = true;
            self.stamp_tick(ctx);
        }
        if self.stamp_pending(ctx) {
            ctx.request_repaint();
            return false;
        }
        true
    }

    /// The pointer moves while the Stamp brush is down: past a few points from the press it sizes the stamp (the distance) and turns it (the way you drag).
    pub(super) fn stamp_follow(&mut self, _ctx: &Context, p: Pos2) {
        let Some(d) = &self.tips.drag else { return };
        let (from, base, per_point) = (d.from, d.base, d.per_point);
        let delta = p - from;
        let (radius, along) = if delta.length() < DRAG_FROM {
            (base, None)
        } else {
            let view = self.ocam().view();
            let (right, up) = (view.row(0).truncate(), view.row(1).truncate());
            // Screen down is +y, so up is its negative.
            (delta.length() * per_point, (right * delta.x - up * delta.y).try_normalize())
        };
        if let Some(d) = &mut self.tips.drag {
            if (d.radius - radius).abs() < d.base * 1e-3 && d.along == along {
                return;
            }
            d.radius = radius;
            d.along = along;
        }
    }

    /// Where the ring of a stamp being dragged out is: its middle, how big, and which way it is turned.
    pub(super) fn stamp_dragging(&self) -> Option<(Vec3, f32, Option<Vec3>)> {
        self.tips.drag.as_ref().filter(|_| self.active.as_ref().is_some_and(|a| a.stroke.tool == Tool::Stamp)).map(|d| (d.centre, d.radius, d.along))
    }

    /// A press while a square of the model is being picked: takes the square's clay (quick) and cuts a stamp from it on a worker, which keeps it when it is done.
    pub(super) fn tips_cut_press(&mut self, ctx: &Context, rect: Rect, p: Pos2) {
        self.tips.cutting = false;
        if self.tips.job.is_some() {
            return;
        }
        let Some(centre) = self.hit(rect, p) else { return };
        let radius = crate::sizemode::world_radius(self.world_size, self.radius, self.ocam().world_per_point(self.ocam().depth_of(centre), rect.height()));
        let (normal, _) = crate::surfring::footprint(&self.mesh, centre, radius).unwrap_or_else(|| (self.ocam().towards_eye(centre), None));
        let patch = Patch::new(centre, normal, self.ocam().view().row(0).truncate(), radius);
        let Some(gathered) = Gathered::of(&self.mesh, &patch) else {
            self.files.say("There's no clay under that square. Put the ring over the horn, ear or nose and try again");
            return;
        };
        let run = CutRun { name: self.tips.panel.lib.next_stamp_name(), patch, kept: None, grown: 0 };
        self.tips_cut_start(ctx, gathered, run);
        self.files.say("Cutting the stamp...");
    }

    /// Sends what was gathered to a worker to be cut (the smoothing of a fine patch takes longer than a frame).
    fn tips_cut_start(&mut self, ctx: &Context, gathered: Gathered, run: CutRun) {
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(gathered.cut(MODEL_SIDE));
            ctx.request_repaint();
        });
        self.tips.job = Some((rx, run));
    }

    /// Keeps the stamp the worker cut, and puts the Stamp brush on it. A cut that has more standing out of it than the square held (the ring was over part of a horn)
    /// is tried again in a bigger square round where its height was, until it stops getting taller.
    fn tips_cut_poll(&mut self, ctx: &Context) {
        let Some((rx, _)) = &self.tips.job else { return };
        let cut = match rx.try_recv() {
            Ok(cut) => cut,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
                return;
            }
            Err(_) => None,
        };
        let Some((_, mut run)) = self.tips.job.take() else { return };
        // What the square held: the cut, and how tall it stands in the model's own units.
        let now = cut.map(|v| {
            let height = v.reach() * run.patch.half;
            (v, height)
        });
        let finished = match (now, run.kept.take()) {
            (None, None) => None,
            (None, Some(kept)) => Some(kept.0),
            (Some(now), kept) => {
                let same = kept.as_ref().is_some_and(|k| now.1 <= k.1 * GROW_SAME);
                if same || run.grown >= GROW_TIMES {
                    Some(now.0)
                } else {
                    let bigger = run.patch.grown(GROW_BY, now.0.heart());
                    match Gathered::of(&self.mesh, &bigger) {
                        Some(gathered) if bigger.half < self.mesh.bounds().radius() => {
                            run.kept = Some(now);
                            run.patch = bigger;
                            run.grown += 1;
                            self.tips_cut_start(ctx, gathered, run);
                            return;
                        }
                        _ => Some(now.0),
                    }
                }
            }
        };
        let name = run.name;
        let Some(vdm) = finished else {
            self.files.say("There's nothing standing out of that square, so there's nothing to keep. Put the ring over the horn, ear or nose, with a little ground round it, and try again");
            return;
        };
        match self.tips.panel.lib.add_stamp(&vdm, &name) {
            Ok(id) => {
                self.tips.panel.show_stamps();
                self.use_stamp(&id);
                let grew = if run.grown > 0 { ", grown to take in the whole of it" } else { "" };
                self.files.say(format!("Kept {name} in Mine{grew}. The Stamp brush is ready to lay it: press for one, or drag out to size and turn it"));
            }
            Err(e) => self.files.say(format!("Couldn't keep it: {e:#}")),
        }
    }

    /// The square being picked, on the model under the pointer.
    pub(super) fn tips_cut_paint(&self, ui: &egui::Ui, rect: Rect, hover: Option<Pos2>) {
        if !self.tips.cutting {
            return;
        }
        let Some(p) = hover.filter(|p| rect.contains(*p) && !self.tips.panel.over) else { return };
        let half = self.ring_px(rect, p);
        let on = self.hit(rect, p).is_some();
        let col = if on { crate::theme::pal().accent } else { crate::theme::pal().text_3 };
        let sq = Rect::from_center_size(p, Vec2::splat(half * 2.0));
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_stroke(sq, 4.0, Line::new(2.0, col), egui::StrokeKind::Middle);
        painter.rect_filled(sq, 4.0, col.gamma_multiply(0.12));
        let words = painter.layout_no_wrap(if on { "Click to keep this as a stamp" } else { "Put it over the model" }.to_string(), crate::theme::medium(12.0), crate::theme::pal().text);
        let at = egui::Align2::CENTER_CENTER.anchor_size(sq.center_bottom() + Vec2::new(0.0, 16.0), words.size());
        painter.rect_filled(at.expand2(Vec2::new(8.0, 4.0)), 6.0, crate::theme::pal().panel);
        painter.galley(at.min, words, crate::theme::pal().text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bench_window_starts_with_nothing_from_the_config_folder() {
        let s = TipsState::new(true);
        assert!(s.stamp.is_none() && !s.cutting && s.drag.is_none());
        assert!(s.panel.folded);
    }
}
