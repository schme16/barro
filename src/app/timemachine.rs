//! The window's side of undo as one timeline (`journal.rs`): once a frame it gathers the work in hand that isn't the clay (the tool and brush
//! settings, `working.rs`, and the points of the curves), hands it to the journal to note a change, and puts it back as a mark of the journal
//! says. The camera is carried by the marks too, though it is never a step: each mark keeps the view it was made in and undo or redo swings
//! the view back to it.
//!
//! What it gathers is a few dozen numbers and the three curves' points, nothing that grows with the mesh.

use std::sync::Arc;

use super::BarroApp;
use super::curve::Kind;
use crate::journal::Journal;
use crate::working::{CurveWork, Working};

impl BarroApp {
    /// The tool and brush settings as they are now.
    fn working_now(&self) -> Working {
        // The brushes' shapes are shared with the last copy while none has changed, so a frame with nothing new copies nothing.
        let per = self.shapes.all();
        let shapes = match self.objs.journal.working_seen() {
            Some(w) if w.shapes.as_slice() == per => w.shapes.clone(),
            _ => Arc::new(per.to_vec()),
        };
        Working {
            object: self.objs.current().id,
            layer: crate::sculptlayers::stack(&self.mesh).and_then(|s| s.active),
            tool: self.tool,
            radius: self.radius,
            world_size: self.world_size,
            strengths: self.strengths,
            shapes,
            auto: self.auto,
            sym: self.sym,
            paint: self.paint,
            set: self.sets.current,
            lock_plane: self.lock_plane,
            trim: self.trim,
            gizmo: self.gizmo.on,
            pose: self.gizmo.pose,
            curve: CurveWork { with: self.curve.with, blend: self.curve.blend, mirror: self.curve.mirror, axis: self.curve.axis, through: self.curve.through, lock_radius: self.curve.lock_radius },
        }
    }

    /// Puts the tool and brush settings back as `w` has them (an undo or a redo of a change of them).
    pub(super) fn working_put(&mut self, w: &Working) {
        self.tool = w.tool;
        self.radius = w.radius;
        self.world_size = w.world_size;
        self.strengths = w.strengths;
        self.shapes.put_all(&w.shapes);
        self.auto = w.auto;
        self.sym = w.sym;
        self.paint = w.paint;
        self.sets.current = w.set;
        self.lock_plane = w.lock_plane;
        self.trim = w.trim;
        if self.gizmo.on && !w.gizmo {
            self.gizmo.arming = false;
        }
        self.gizmo.on = w.gizmo;
        self.gizmo.pose = w.pose;
        let c = w.curve;
        (self.curve.with, self.curve.blend, self.curve.mirror, self.curve.axis, self.curve.through, self.curve.lock_radius) = (c.with, c.blend, c.mirror, c.axis, c.through, c.lock_radius);
        // The layer is the object's own: only the one it was set for takes it back, and only if it is still there.
        if w.object == self.objs.current().id
            && let Some(s) = self.mesh.layers.stack.as_mut()
            && s.active != w.layer
            && w.layer.is_none_or(|l| l < s.list.len())
        {
            s.active = w.layer;
        }
    }

    /// Once a frame, before the journal's own look: tells it the view and what the settings and the curves are now, for it to note a change
    /// as one step, once nothing is held down or being dragged (a slider held, a point dragged round, a key held down for a repeat).
    pub(super) fn timeline_watch(&mut self, ctx: &egui::Context) {
        self.objs.journal.set_view(self.cam.pose());
        // A walk through the histories can move what is watched (undoing a layer edit puts the layer back): that isn't a change to note.
        if self.history.busy() || self.history.held() > 0 {
            let now = self.working_now();
            self.objs.journal.saw_settings(now);
            return;
        }
        // A press of Undo or Redo is about to go in: what was changed before it counts first.
        let held = ctx.input(|i| i.pointer.any_down() || !i.keys_down.is_empty() || i.smooth_scroll_delta != egui::Vec2::ZERO);
        let calm = self.objs.journal.pressed().is_some() || (!held && self.active.is_none() && self.finishing.is_none() && !self.adjust.active());
        self.timeline_look(calm);
    }

    /// Notes what has changed so far, held or not: before something that has to come after it in the timeline.
    pub(super) fn timeline_flush(&mut self) {
        self.timeline_look(true);
    }

    fn timeline_look(&mut self, calm: bool) {
        let now = self.working_now();
        self.objs.journal.watch_settings(&now, calm);
        for kind in [Kind::Tube, Kind::Lathe, Kind::Trace] {
            let (owner, j): (u64, &mut Journal) = (self.curve.owner, &mut self.objs.journal);
            j.watch_curve(kind, owner, self.curve.edit(kind), calm);
        }
    }

    /// The settings and the curves are as they are now because the window put them so (an undo, a redo, **Make it clay**): not changes to note.
    pub(super) fn timeline_saw(&mut self) {
        let now = self.working_now();
        self.objs.journal.saw_settings(now);
        for kind in [Kind::Tube, Kind::Lathe, Kind::Trace] {
            self.objs.journal.forget_curve(kind);
        }
    }
}
