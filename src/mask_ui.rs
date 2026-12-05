//! The mask's tools in the window: the Mask menu, the box and lasso you drag, and the operation
//! that is running. The work itself is in `maskops.rs`; this keeps `app.rs` to a few hooks.

use std::time::Duration;

use egui::{Color32, Pos2, Rect, Stroke as Line};
use glam::Vec2;

use crate::brush::{Dirty, Step};
use crate::camera::OrbitCamera;
use crate::hide::{self, Change};
use crate::keymap::{Action, with_key};
use crate::maskops::{self, Eye, Job, Op, Shape, Sight};
use crate::mesh::SculptMesh;
use crate::theme::pal;

/// How long one frame may spend on a mask operation before leaving the rest for the next.
const BUDGET: Duration = Duration::from_millis(6);

/// What a drag in the view does when it paints the mask.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pick {
    Brush,
    Box,
    Lasso,
}

/// What the menu asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ask {
    Invert,
    Clear,
    Blur,
    Sharpen,
    Grow,
    Shrink,
    Cavity,
    Peaks,
    /// Opens the panel that makes the masked part a shell of its own (`app/extract.rs`).
    Extract,
    /// Hiding (see `hide.rs`): these ask for the same kind of job the mask's do.
    HideMasked,
    HideUnmasked,
    ShowAll,
    InvertHidden,
    GrowShown,
    ShrinkShown,
    /// The next drag in the view hides a box or a lasso.
    ArmBox,
    ArmLasso,
}

/// A box or lasso being dragged.
struct Drag {
    points: Vec<Pos2>,
    lasso: bool,
    /// Hides what it covers instead of masking it.
    hide: bool,
}

pub struct MaskTools {
    pub pick: Pick,
    /// How far grow, shrink and blur reach, as a fraction of the model's radius.
    pub amount: f32,
    job: Option<Job>,
    hide_job: Option<hide::Job>,
    drag: Option<Drag>,
    /// The next drag in the view hides a box or a lasso of the model (armed from the menu, until one is done or Esc).
    pub hide_arm: Option<Pick>,
}

impl Default for MaskTools {
    fn default() -> MaskTools {
        MaskTools { pick: Pick::Brush, amount: 0.08, job: None, hide_job: None, drag: None, hide_arm: None }
    }
}

impl MaskTools {
    /// Whether an operation is still working (and the mask mustn't be painted meanwhile).
    pub fn busy(&self) -> bool {
        self.job.is_some() || self.hide_job.is_some()
    }

    /// Drops what's under way, for a new model.
    pub fn reset(&mut self) {
        self.job = None;
        self.hide_job = None;
        self.drag = None;
        self.hide_arm = None;
    }

    /// The menu's buttons. Returns what was asked for.
    pub fn menu(&mut self, ui: &mut egui::Ui, mask_is_empty: bool, hidden: bool) -> Option<Ask> {
        let mut ask = None;
        let idle = !self.busy();
        ui.set_min_width(250.0);
        ui.label(egui::RichText::new("Mask what's safe").color(pal().text_2));
        ui.label(egui::RichText::new("Masked clay doesn't move under any brush. Hold Ctrl with any brush to paint it; add Alt to rub it out.").size(11.5).color(pal().text_3));
        ui.add_space(6.0);
        ui.label("Paint with");
        ui.horizontal(|ui| {
            for (p, name, tip) in [
                (Pick::Brush, "Brush", "Paint the mask with the brush"),
                (Pick::Box, "Box", "Drag a box to mask what it covers of the visible surface (Ctrl+Shift+drag from any brush)"),
                (Pick::Lasso, "Lasso", "Draw round what to mask"),
            ] {
                ui.selectable_value(&mut self.pick, p, name).on_hover_text(tip);
            }
        });
        ui.add_space(6.0);
        ui.label("Whole mask");
        ui.horizontal_wrapped(|ui| {
            for (a, name, tip, enabled) in [
                (Ask::Invert, "Invert", with_key("Swap masked and free", Action::MaskInvert), idle),
                (Ask::Clear, "Clear", with_key("Free everything", Action::MaskClear), idle && !mask_is_empty),
                (Ask::Sharpen, "Sharpen", "Firm up soft edges".to_string(), idle && !mask_is_empty),
                (Ask::Cavity, "By cavity", "Mask the hollows and creases".to_string(), idle),
                (Ask::Peaks, "By peaks", "Mask the ridges and bumps".to_string(), idle),
                (Ask::Extract, "Extract as a shell...", "Turn the masked part into a shell of its own, with a live preview of the thickness. For plates, capes, collars and boots. This model stays as it is".to_string(), !mask_is_empty),
            ] {
                if ui.add_enabled(enabled, egui::Button::new(name)).on_hover_text(tip).clicked() {
                    ask = Some(a);
                }
            }
        });
        ui.add_space(6.0);
        ui.label("Edges");
        ui.horizontal(|ui| {
            ui.label("Reach");
            ui.add(egui::Slider::new(&mut self.amount, 0.01..=0.5).logarithmic(true).show_value(false)).on_hover_text("How far Grow, Shrink and Blur go, against the size of the model");
        });
        ui.horizontal_wrapped(|ui| {
            for (a, name, tip) in [
                (Ask::Grow, "Grow", "Spread the mask outwards by Reach"),
                (Ask::Shrink, "Shrink", "Eat the mask in from its edge by Reach"),
                (Ask::Blur, "Blur", "Soften the mask's edge over Reach"),
            ] {
                if ui.add_enabled(idle && !mask_is_empty, egui::Button::new(name)).on_hover_text(tip).clicked() {
                    ask = Some(a);
                }
            }
        });
        ui.separator();
        ui.label(egui::RichText::new("Hide parts of the model").color(pal().text_2));
        ui.label(egui::RichText::new(format!("Hidden clay is out of the view and out of reach of every brush, and comes back with Show all. Hold {} and drag to hide a box of it ({} for a lasso).", crate::keymap::hints(Action::HideBox), crate::keymap::hints(Action::HideLasso))).size(11.5).color(pal().text_3));
        ui.add_space(6.0);
        ui.label("Hide what you drag over");
        ui.horizontal(|ui| {
            for (a, p, name, tip) in [
                (Ask::ArmBox, Pick::Box, "Box", format!("Then drag a box over the model to hide the visible surface it covers (hold {} and drag, any time)", crate::keymap::hints(Action::HideBox))),
                (Ask::ArmLasso, Pick::Lasso, "Lasso", format!("Then draw round the part to hide (hold {} and drag, any time)", crate::keymap::hints(Action::HideLasso))),
            ] {
                if ui.add_enabled(idle, egui::Button::selectable(self.hide_arm == Some(p), name)).on_hover_text(tip).clicked() {
                    ask = Some(a);
                }
            }
        });
        ui.add_space(6.0);
        ui.label("Whole model");
        ui.horizontal_wrapped(|ui| {
            for (a, name, tip, enabled) in [
                (Ask::HideMasked, "Hide masked", with_key("Hide everything that's masked", Action::HideMasked), idle && !mask_is_empty),
                (Ask::HideUnmasked, "Hide unmasked", with_key("Hide everything that isn't masked, to work on the masked part alone", Action::HideUnmasked), idle && !mask_is_empty),
                (Ask::InvertHidden, "Swap hidden", "Show what's hidden and hide what's shown".to_string(), idle && hidden),
                (Ask::ShowAll, "Show all", with_key("Bring everything back", Action::ShowAll), idle && hidden),
            ] {
                if ui.add_enabled(enabled, egui::Button::new(name)).on_hover_text(tip).clicked() {
                    ask = Some(a);
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            for (a, name, tip) in [(Ask::GrowShown, "Grow shown", "Show a little more round the edge of what's shown, by Reach"), (Ask::ShrinkShown, "Shrink shown", "Hide a little of the edge of what's shown, by Reach")] {
                if ui.add_enabled(idle && hidden, egui::Button::new(name)).on_hover_text(tip).clicked() {
                    ask = Some(a);
                }
            }
        });
        if let Some(job) = &self.job {
            ui.add_space(6.0);
            ui.add(egui::ProgressBar::new(job.progress()).text(format!("{}...", job.op().name())).desired_width(230.0));
        }
        if let Some(job) = &self.hide_job {
            ui.add_space(6.0);
            ui.add(egui::ProgressBar::new(job.progress()).text(format!("{}...", job.op().name())).desired_width(230.0));
        }
        ask
    }

    /// Starts what the menu asked for, apart from Clear (see `clear`).
    pub fn begin(&mut self, mesh: &SculptMesh, ask: Ask) {
        if self.busy() {
            return;
        }
        let edge = maskops::mean_edge(mesh);
        let distance = self.amount * mesh.bounds().radius();
        let hide_op = match ask {
            Ask::HideMasked => Some(hide::Op::Masked),
            Ask::HideUnmasked => Some(hide::Op::Unmasked),
            Ask::InvertHidden => Some(hide::Op::Invert),
            Ask::GrowShown => Some(hide::Op::Grow { rings: maskops::rings_for(distance, edge) }),
            Ask::ShrinkShown => Some(hide::Op::Shrink { rings: maskops::rings_for(distance, edge) }),
            _ => None,
        };
        if let Some(op) = hide_op {
            if !(matches!(ask, Ask::HideMasked | Ask::HideUnmasked) && mesh.mask.is_empty()) {
                self.hide_job = Some(hide::Job::start(op, mesh));
            }
            return;
        }
        let op = match ask {
            Ask::ArmBox => {
                self.hide_arm = if self.hide_arm == Some(Pick::Box) { None } else { Some(Pick::Box) };
                return;
            }
            Ask::ArmLasso => {
                self.hide_arm = if self.hide_arm == Some(Pick::Lasso) { None } else { Some(Pick::Lasso) };
                return;
            }
            Ask::HideMasked | Ask::HideUnmasked | Ask::InvertHidden | Ask::GrowShown | Ask::ShrinkShown | Ask::ShowAll => return,
            Ask::Invert => Op::Invert,
            Ask::Clear | Ask::Extract => return,
            Ask::Blur => Op::Blur { passes: maskops::blur_passes_for(distance, edge) },
            Ask::Sharpen => Op::Sharpen { passes: 1 },
            Ask::Grow => Op::Grow { rings: maskops::rings_for(distance, edge) },
            Ask::Shrink => Op::Shrink { rings: maskops::rings_for(distance, edge) },
            Ask::Cavity => Op::Cavity { peaks: false },
            Ask::Peaks => Op::Cavity { peaks: true },
        };
        self.job = Some(Job::start(op, mesh.mask.values(), mesh.pos.len()));
    }

    /// Frees everything at once: the undo step puts the old values back.
    pub fn clear(&mut self, mesh: &mut SculptMesh, dirty: &mut Dirty) -> Option<Step> {
        if self.busy() || mesh.mask.is_empty() {
            return None;
        }
        let zeros = vec![0.0; mesh.pos.len()];
        let (verts, mask) = maskops::diff(mesh.mask.values(), &zeros);
        mesh.mask.clear();
        for &v in &verts {
            dirty.note_mask(v);
        }
        (!verts.is_empty()).then(|| Step { verts, pos: Vec::new(), mask, ..Step::default() })
    }

    /// Shows everything again at once: the change comes back for undo.
    pub fn show_all(&mut self, mesh: &mut SculptMesh, dirty: &mut Dirty) -> Option<Change> {
        if self.busy() || !mesh.hide.any() {
            return None;
        }
        let change = mesh.set_hidden(Vec::new());
        dirty.note_hide();
        (!change.is_empty()).then_some(change)
    }

    /// Gives the running hide operation its time this frame; when it finishes, the new bits go in and the change comes back for undo.
    pub fn tick_hide(&mut self, mesh: &mut SculptMesh, dirty: &mut Dirty) -> (bool, Option<Change>) {
        let Some(job) = &mut self.hide_job else { return (false, None) };
        if !job.step(mesh, BUDGET) {
            return (true, None);
        }
        let bits = self.hide_job.take().unwrap().finish();
        let change = mesh.set_hidden(bits);
        if change.is_empty() {
            return (false, None);
        }
        dirty.note_hide();
        (false, Some(change))
    }

    /// Gives the running operation its time this frame. When it finishes, the new mask goes in
    /// and the undo step comes back. True in the first of the pair while it still has work to do,
    /// so the app asks for another frame.
    pub fn tick(&mut self, mesh: &mut SculptMesh, dirty: &mut Dirty) -> (bool, Option<Step>) {
        let Some(job) = &mut self.job else { return (false, None) };
        if !job.step(mesh, BUDGET) {
            return (true, None);
        }
        let job = self.job.take().unwrap();
        let (work, verts, old) = job.finish(mesh.mask.values());
        mesh.mask.install(work);
        for &v in &verts {
            dirty.note_mask(v);
        }
        (false, (!verts.is_empty()).then(|| Step { verts, pos: Vec::new(), mask: old, ..Step::default() }))
    }

    /// A box or lasso starts at `p`.
    pub fn press(&mut self, p: Pos2, lasso: bool, hide: bool) {
        self.drag = Some(Drag { points: vec![p], lasso, hide });
    }

    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn drag_to(&mut self, p: Pos2) {
        let Some(d) = &mut self.drag else { return };
        if d.lasso {
            if d.points.last().is_none_or(|l| l.distance(p) >= 3.0) {
                d.points.push(p);
            }
        } else {
            d.points.truncate(1);
            d.points.push(p);
        }
    }

    /// The drag is over: starts masking (or, with `remove`, freeing) what it covered.
    pub fn release(&mut self, mesh: &SculptMesh, cam: &OrbitCamera, rect: Rect, remove: bool) {
        let Some(d) = self.drag.take() else { return };
        if self.busy() || d.points.len() < 2 {
            return;
        }
        let v = |p: &Pos2| Vec2::new(p.x, p.y);
        let shape = if d.lasso {
            if d.points.len() < 3 {
                return;
            }
            Shape::Lasso(d.points.iter().map(v).collect())
        } else {
            let (a, b) = (v(&d.points[0]), v(d.points.last().unwrap()));
            if (a - b).abs().min_element() < 2.0 {
                return;
            }
            Shape::Box(a, b)
        };
        let aspect = rect.width() / rect.height().max(1.0);
        let view = cam.view();
        let centre = mesh.bounds().centre();
        let sight = Sight {
            view,
            view_proj: cam.projection(aspect) * view,
            eye: if cam.ortho { Eye::Along(cam.forward()) } else { Eye::Point(cam.eye()) },
            origin: v(&rect.min),
            size: Vec2::new(rect.width(), rect.height()),
            world_per_point: cam.world_per_point(cam.depth_of(centre), rect.height()),
        };
        if d.hide {
            self.hide_job = Some(hide::Job::start(hide::Op::Cover { shape, sight }, mesh));
            self.hide_arm = None;
        } else {
            self.job = Some(Job::start(Op::Select { shape, sight, remove }, mesh.mask.values(), mesh.pos.len()));
        }
    }

    /// The outline being dragged, in the brass accent (grey when it will free instead).
    pub fn paint(&self, painter: &egui::Painter, removing: bool) {
        let Some(d) = &self.drag else { return };
        let col = if removing { pal().text_2 } else { pal().accent };
        if d.lasso {
            let mut pts = d.points.clone();
            if pts.len() >= 3 {
                pts.push(pts[0]);
            }
            painter.add(egui::Shape::line(pts, Line::new(1.5, col)));
        } else if d.points.len() >= 2 {
            let r = Rect::from_two_pos(d.points[0], *d.points.last().unwrap());
            painter.rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 28));
            painter.rect_stroke(r, 0.0, Line::new(1.5, col), egui::StrokeKind::Inside);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn painted() -> SculptMesh {
        let mut m = SculptMesh::icosphere(4, 1.0);
        m.mask.ensure(m.pos.len());
        for v in 0..m.pos.len() {
            if m.pos[v].z > 0.6 {
                m.mask.set(v, 1.0);
            }
        }
        m
    }

    fn finish(tools: &mut MaskTools, m: &mut SculptMesh, d: &mut Dirty) -> Option<Step> {
        loop {
            let (more, step) = tools.tick(m, d);
            if !more {
                return step;
            }
        }
    }

    #[test]
    fn an_operation_gives_one_undo_step_that_puts_the_mask_back() {
        let mut m = painted();
        let before = m.mask.values().to_vec();
        let (mut tools, mut dirty) = (MaskTools::default(), Dirty::default());
        dirty.begin(m.pos.len());
        tools.begin(&m, Ask::Invert);
        assert!(tools.busy());
        let mut step = finish(&mut tools, &mut m, &mut dirty).expect("invert changes every vertex");
        assert!(!tools.busy());
        assert!((0..m.pos.len()).all(|v| m.mask.get(v) == 1.0 - before[v]));
        // The pages the change touched are listed for the GPU.
        dirty.finish(&mut m);
        assert!(!dirty.pages.is_empty());
        step.swap(&mut m, &mut dirty);
        assert_eq!(m.mask.values(), before.as_slice());
    }

    #[test]
    fn clear_frees_everything_and_undo_brings_it_back() {
        let mut m = painted();
        let before = m.mask.values().to_vec();
        let (mut tools, mut dirty) = (MaskTools::default(), Dirty::default());
        dirty.begin(m.pos.len());
        let mut step = tools.clear(&mut m, &mut dirty).unwrap();
        assert!(m.mask.is_empty());
        assert!(tools.clear(&mut m, &mut dirty).is_none(), "nothing left to clear");
        step.swap(&mut m, &mut dirty);
        assert_eq!(m.mask.values(), before.as_slice());
    }

    #[test]
    fn an_operation_that_changes_nothing_leaves_no_step() {
        let mut m = SculptMesh::icosphere(3, 1.0);
        let (mut tools, mut dirty) = (MaskTools::default(), Dirty::default());
        dirty.begin(m.pos.len());
        tools.begin(&m, Ask::Cavity);
        assert!(finish(&mut tools, &mut m, &mut dirty).is_none());
        assert!(m.mask.is_empty(), "a plain ball has no hollows, so no mask is made");
    }
}
