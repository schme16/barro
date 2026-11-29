//! Walking a Grab's reach while the pointer rests over the clay, so the press finds it done. The press of a grab with
//! Topological on walks the surface from where it lands (4 ms and more on a ball of rough clay at level 9, 13 ms for an
//! Elastic grab's wider one), and the pointer almost always rests a moment before it presses, so the walk goes there.

use egui::Pos2;
use glam::Vec3;

use super::BarroApp;
use crate::brush::{Prewalk, Stroke, Tool};

/// How long the pointer stays where it is before the walk is made, in seconds: long enough that a pointer passing over the clay doesn't pay for a walk it will never use.
const REST: f64 = 0.06;

/// Where the pointer has been resting and what was walked for it.
#[derive(Default)]
pub struct Rest {
    /// Where the pointer is, and since when.
    at: Option<(Pos2, f64)>,
    /// What was walked, and the clay it was walked on (the model's revision and which object).
    walked: Option<(Prewalk, u64, usize)>,
}

impl Rest {
    /// The walk made ahead, if it was made for this place and size on this clay as it is now.
    pub fn take(&mut self, rev: u64, object: usize) -> Option<Prewalk> {
        self.walked.take().filter(|(_, r, o)| *r == rev && *o == object).map(|(w, _, _)| w)
    }
}

impl BarroApp {
    /// Called as the brush ring is drawn at `centre` (`radius` big) for the pointer at `p`: once the pointer has rested, walks what a press there would walk.
    pub(super) fn rest_walk(&mut self, ctx: &egui::Context, tool: Tool, p: Pos2, centre: Vec3, radius: f32) {
        if !self.auto.topological || !matches!(tool, Tool::Grab | Tool::ElasticGrab) || self.active.is_some() {
            self.rest = Rest::default();
            return;
        }
        let now = ctx.input(|i| i.time);
        let since = match self.rest.at {
            Some((q, t)) if q == p => t,
            _ => {
                self.rest.at = Some((p, now));
                now
            }
        };
        if now - since < REST {
            // Nothing else may ask for a frame when the pointer stops, so ask for the one that finds it rested.
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(REST - (now - since) + 0.005));
            return;
        }
        let stamped = self.shapes.tip_of(tool).is_some();
        let reach = Stroke::grab_reach(tool, radius, stamped);
        let fresh = self.rest.walked.as_ref().is_some_and(|(w, rev, object)| *rev == self.rev && *object == self.objs.active && w.is_for(centre, reach));
        if !fresh {
            self.rest.walked = Some((Stroke::prewalk(tool, &self.mesh, centre, radius, stamped), self.rev, self.objs.active));
        }
    }
}
