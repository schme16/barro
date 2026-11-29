//! What symmetry looks like on the view: the **Symmetry** menu, a faint sheet for each mirror
//! plane with a line where it cuts the model, the radial axis, and a ghost ring where each copy of
//! the brush lands. All of it is drawn over the view, so it costs the model's draw nothing.

use egui::{Color32, Pos2, Rect, Stroke};
use glam::{Affine3A, Vec3};

use crate::camera::OrbitCamera;
use crate::mesh::SculptMesh;
use crate::surfring::{self, Look, Projector, Spot};
use crate::symmetry::{Axis, MAX_RADIAL, Symmetry};
use crate::theme::pal;

/// How many rays go round each plane to find where it cuts the model.
const CUT_RAYS: usize = 120;

/// How long a frame spends finding the cut, at most (it carries on in the next).
const CUT_BUDGET: std::time::Duration = std::time::Duration::from_millis(3);

/// One mirror plane's cut through the model: the points where rays met the surface, in order
/// round the plane, with the surface's direction there (`None` where a ray found nothing).
struct Cut {
    axis: Axis,
    points: Vec<Option<(Vec3, Vec3)>>,
}

/// What was true when the cuts were found; they're found again when it isn't.
#[derive(PartialEq)]
struct Key {
    rev: u64,
    sym: Symmetry,
    frame: Affine3A,
}

/// Cuts being found a few rays a frame, so a big model doesn't hold a frame up while it's done.
struct Building {
    key: Key,
    cuts: Vec<Cut>,
    /// Which cut, and the next ray of it.
    at: (usize, usize),
}

#[derive(Default)]
pub struct Guides {
    cuts: Vec<Cut>,
    /// What `cuts` were found for.
    key: Option<Key>,
    building: Option<Building>,
}

/// The menu: planes, radial, local or world, and whether to draw them.
pub fn menu(ui: &mut egui::Ui, sym: &mut Symmetry) {
    ui.label("Mirror across");
    ui.horizontal(|ui| {
        for a in Axis::ALL {
            let tip = match a {
                Axis::X => crate::keymap::with_key("Sculpt both sides at once", crate::keymap::Action::MirrorX),
                Axis::Y => "Sculpt above and below the plane at once".to_string(),
                Axis::Z => "Sculpt front and back at once".to_string(),
            };
            ui.toggle_value(&mut sym.mirror[a as usize], a.name()).on_hover_text(tip);
        }
    });
    ui.separator();
    ui.checkbox(&mut sym.radial, "Radial").on_hover_text("Copy every dab round an axis, like the petals of a flower");
    ui.add_enabled_ui(sym.radial, |ui| {
        ui.horizontal(|ui| {
            ui.label("Copies");
            ui.add(egui::DragValue::new(&mut sym.count).range(2..=MAX_RADIAL));
        });
        ui.horizontal(|ui| {
            ui.label("Round");
            for a in Axis::ALL {
                ui.selectable_value(&mut sym.axis, a, a.name());
            }
        });
    });
    ui.separator();
    ui.horizontal(|ui| {
        ui.selectable_value(&mut sym.local, false, "World").on_hover_text("Planes and axis along the scene's own X, Y and Z");
        ui.selectable_value(&mut sym.local, true, "Local").on_hover_text("Planes and axis along the model's own X, Y and Z, wherever it has been turned to");
    });
    ui.checkbox(&mut sym.show, "Show the planes").on_hover_text("A faint sheet where each plane is, and a line where it cuts the model");
    ui.separator();
    if ui.add_enabled(sym.is_on(), egui::Button::new("All off")).clicked() {
        sym.off();
        ui.close();
    }
}

/// Where a point of the world falls on the view, if it's in front of the camera.
pub fn to_screen(cam: &OrbitCamera, rect: Rect, p: Vec3) -> Option<Pos2> {
    let aspect = rect.width() / rect.height().max(1.0);
    let clip = cam.projection(aspect) * cam.view() * p.extend(1.0);
    (clip.w > 0.0).then(|| {
        let ndc = clip.truncate() / clip.w;
        Pos2::new(rect.min.x + (ndc.x + 1.0) * 0.5 * rect.width(), rect.min.y + (1.0 - ndc.y) * 0.5 * rect.height())
    })
}

/// Two directions along a plane, at right angles.
fn across(normal: Vec3) -> (Vec3, Vec3) {
    let u = normal.any_orthonormal_vector();
    (u, normal.cross(u))
}

impl Guides {
    /// Draws the planes, the axis and (when the brush is over the model) a ghost ring for each
    /// copy. `rev` changes whenever the model's shape does; `landing` is where the brush is on the
    /// model, how it's dressed and which way is the screen's right in the world. Everything is in the object's own space: `cam` is the camera as the object sees it (`OrbitCamera::in_frame`) and `frame` is the object's placement, which says where the planes are.
    #[allow(clippy::too_many_arguments)]
    pub fn paint(&mut self, painter: &egui::Painter, rect: Rect, cam: &OrbitCamera, mesh: &SculptMesh, sym: &Symmetry, frame: Affine3A, rev: u64, stroking: bool, landing: Option<(&Spot, &Look, Vec3)>) {
        if !sym.is_on() {
            *self = Guides::default();
            return;
        }
        let b = mesh.bounds();
        let (centre, reach) = (b.centre(), b.radius());
        if sym.show {
            let planes = sym.planes_in(frame);
            let key = Key { rev, sym: *sym, frame };
            // The cut is found again after a stroke, not during one, so a stroke doesn't wait on it.
            if stroking {
                self.building = None;
            } else if self.key.as_ref() != Some(&key) || self.building.is_some() {
                if self.building.as_ref().is_none_or(|b| b.key != key) {
                    let cuts = planes.iter().map(|&(axis, ..)| Cut { axis, points: Vec::new() }).collect();
                    self.building = Some(Building { key, cuts, at: (0, 0) });
                }
                if self.build(mesh, &planes, centre, reach) {
                    painter.ctx().request_repaint();
                }
            }
            if self.cuts.is_empty() && self.key.is_none() {
                // Nothing found yet: show what's been found so far.
                if let Some(b) = &self.building {
                    for cut in &b.cuts {
                        line_of(painter, rect, cam, cut);
                    }
                }
            }
            for &(axis, o, n) in &planes {
                self.sheet(painter, rect, cam, o, n, centre, reach);
                if let Some(cut) = self.cuts.iter().find(|c| c.axis == axis) {
                    line_of(painter, rect, cam, cut);
                }
            }
            if let Some((o, d)) = sym.radial_axis_in(frame) {
                let along = (centre - o).dot(d);
                let mid = o + d * along;
                let ends = [mid - d * reach * 1.4, mid + d * reach * 1.4];
                if let (Some(a), Some(c)) = (to_screen(cam, rect, ends[0]), to_screen(cam, rect, ends[1])) {
                    painter.line_segment([a, c], Stroke::new(1.0, pal().accent.gamma_multiply(0.55)));
                }
            }
        }
        if let Some((spot, look, toward)) = landing {
            let proj = Projector::new(cam, rect);
            let mut shown = vec![spot.centre];
            for t in sym.copies_in(frame).iter().skip(1) {
                let copy = spot.through(t);
                // A copy on a plane or the axis is the brush itself.
                if shown.iter().any(|s| s.distance(copy.centre) < spot.radius * 0.02) {
                    continue;
                }
                shown.push(copy.centre);
                // The copies on the far side of the model, facing away, are hidden by it.
                if copy.normal.dot(cam.towards_eye(copy.centre)) < 0.0 {
                    continue;
                }
                surfring::paint(painter, &proj, &Look { pressed: None, ..*look }, &copy, true, toward);
            }
        }
    }

    /// Finds more of the cuts, for as long as a frame can spare. True while there's more to do.
    fn build(&mut self, mesh: &SculptMesh, planes: &[(Axis, Vec3, Vec3)], centre: Vec3, reach: f32) -> bool {
        let started = std::time::Instant::now();
        let Some(b) = &mut self.building else { return false };
        while b.at.0 < planes.len() {
            let (axis, o, n) = planes[b.at.0];
            debug_assert!(b.cuts[b.at.0].axis == axis);
            b.cuts[b.at.0].points.push(cut_ray(mesh, o, n, centre, reach, b.at.1));
            b.at.1 += 1;
            if b.at.1 > CUT_RAYS {
                b.at = (b.at.0 + 1, 0);
            }
            if started.elapsed() > CUT_BUDGET {
                return true;
            }
        }
        if let Some(done) = self.building.take() {
            self.cuts = done.cuts;
            self.key = Some(done.key);
        }
        false
    }

    /// A faint sheet for a plane, a little wider than the model.
    #[allow(clippy::too_many_arguments)]
    fn sheet(&self, painter: &egui::Painter, rect: Rect, cam: &OrbitCamera, o: Vec3, n: Vec3, centre: Vec3, reach: f32) {
        let mid = centre - n * (centre - o).dot(n);
        let (u, v) = across(n);
        let half = reach * 1.15;
        let corners: Vec<Pos2> = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].iter().filter_map(|&(a, c)| to_screen(cam, rect, mid + u * (a * half) + v * (c * half))).collect();
        if corners.len() == 4 {
            let tint = pal().accent;
            painter.add(egui::Shape::convex_polygon(corners, Color32::from_rgba_unmultiplied(tint.r(), tint.g(), tint.b(), 14), Stroke::new(1.0, tint.gamma_multiply(0.3))));
        }
    }
}

/// One ray of a cut: in from outside, along the plane, at the `i`th of the angles round it, stopping at the
/// first surface it meets (with the surface's direction there).
fn cut_ray(mesh: &SculptMesh, o: Vec3, n: Vec3, centre: Vec3, reach: f32, i: usize) -> Option<(Vec3, Vec3)> {
    let mid = centre - n * (centre - o).dot(n);
    let (u, v) = across(n);
    let a = std::f32::consts::TAU * i as f32 / CUT_RAYS as f32;
    let out = u * a.cos() + v * a.sin();
    let start = mid + out * reach * 1.6;
    mesh.raycast(start, -out).map(|(t, tri)| {
        let [p, q, r] = mesh.tris[tri as usize];
        (start - out * t, (mesh.nrm[p as usize] + mesh.nrm[q as usize] + mesh.nrm[r as usize]).normalize_or_zero())
    })
}

/// The cut as a line over the model; where it runs round the back it's left out.
fn line_of(painter: &egui::Painter, rect: Rect, cam: &OrbitCamera, cut: &Cut) {
    let stroke = Stroke::new(1.5, pal().accent.gamma_multiply(0.75));
    let mut last: Option<Pos2> = None;
    for p in &cut.points {
        let here = p.filter(|(at, n)| n.dot(cam.towards_eye(*at)) > 0.0).and_then(|(at, _)| to_screen(cam, rect, at));
        if let (Some(a), Some(b)) = (last, here) {
            painter.line_segment([a, b], stroke);
        }
        last = here;
    }
}
