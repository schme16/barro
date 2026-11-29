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
}

/// What the library and the Stamp brush keep in the window.
pub struct TipsState {
    pub panel: TipsPanel,
    /// The stamp the Stamp brush lays, read from the library.
    pub stamp: Option<(String, Arc<Vdm>)>,
    pub drag: Option<StampDrag>,
    /// A square of the model is being picked to keep as a stamp.
    pub cutting: bool,
    /// A stamp being cut on a worker (the smoothing of a fine patch takes longer than a frame), and what it is to be called.
    job: Option<(std::sync::mpsc::Receiver<Option<Vdm>>, String)>,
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
        let mut state = TipsState { panel, stamp, drag: None, cutting: false, job: None };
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
    /// The panel, in the stack above the pictures; and what it asks for.
    pub(super) fn tips_panel(&mut self, ctx: &Context, vp: Rect) {
        let tool = self.tool;
        let lift = 30.0 + self.objpanel.height + 10.0 + self.layers.panel.height + 10.0 + self.refs.panel.height + 10.0;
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

    /// A stroke with the Stamp brush has begun at `p`: lays the stamp at the ring's size, ready to be dragged out.
    pub(super) fn stamp_begin(&mut self, ctx: &Context, rect: Rect, p: Pos2, spot: &crate::strokepath::Spot) {
        let Some((_, data)) = self.tips.stamp.clone() else { return };
        let Some((centre, radius)) = self.dab_site(rect, p, spot) else { return };
        let strength = self.strengths[Tool::Stamp as usize] * spot.pressure;
        let per_point = self.per_point(rect, p);
        let lean = self.lean(spot.tilt);
        if let Some(a) = &mut self.active {
            a.stroke.stamp_with(data);
            a.stroke.set_lean(lean);
        }
        self.tips.drag = Some(StampDrag { centre, base: radius, radius, from: p, strength, along: None, per_point });
        let invert = self.inverting(ctx);
        self.stamp_lay(invert);
    }

    /// Lays the stamp as the drag has it now (taking back what it laid before).
    fn stamp_lay(&mut self, invert: bool) {
        let Some(d) = &self.tips.drag else { return };
        let dab = Dab { centre: d.centre, radius: d.radius, strength: d.strength.min(1.0), invert };
        let along = d.along;
        if let Some(a) = &mut self.active {
            a.stroke.stamp_turn(along);
            a.stroke.restamp(&mut self.mesh, dab, &mut self.dirty);
        }
    }

    /// The pointer moves while the Stamp brush is down: past a few points from the press it sizes the stamp (the distance) and turns it (the way you drag).
    pub(super) fn stamp_follow(&mut self, ctx: &Context, p: Pos2) {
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
        let invert = self.inverting(ctx);
        self.stamp_lay(invert);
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
        let name = self.tips.panel.lib.next_stamp_name();
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(gathered.cut(MODEL_SIDE, 3000.0));
            ctx.request_repaint();
        });
        self.tips.job = Some((rx, name));
        self.files.say("Cutting the stamp...");
    }

    /// Keeps the stamp the worker cut, and puts the Stamp brush on it.
    fn tips_cut_poll(&mut self, ctx: &Context) {
        let Some((rx, name)) = &self.tips.job else { return };
        let cut = match rx.try_recv() {
            Ok(cut) => cut,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
                return;
            }
            Err(_) => None,
        };
        let name = name.clone();
        self.tips.job = None;
        let Some(vdm) = cut else {
            self.files.say("There's nothing standing out of that square, so there's nothing to keep. Put the ring over the horn, ear or nose, with a little ground round it, and try again");
            return;
        };
        match self.tips.panel.lib.add_stamp(&vdm, &name) {
            Ok(id) => {
                self.tips.panel.show_stamps();
                self.use_stamp(&id);
                self.files.say(format!("Kept {name} in Mine. The Stamp brush is ready to lay it: press for one, or drag out to size and turn it"));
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
