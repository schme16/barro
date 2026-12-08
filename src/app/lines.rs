//! The window's side of the Lines tool: drawing guide and seam lines on the clay (`lines.rs` holds what a line is and how it is snapped), the
//! overlay that shows them, the keeping of them as the model changes, and what the Remesh menu and the For baking dialog ask of them.
//!
//! **Drawing.** A drag on the model lays a line along it: the points the pointer passes over are joined by the shortest paths along the model's
//! edges, so the line is always a run of real edges. A plain click puts a waypoint instead, each joined to the one before by the shortest path, and
//! Enter (or **Finish**) ends the line; Escape drops it. Alt+click on a line takes it away. Each of these is one undo step (`History::push_lines`).
//!
//! **Cost.** With no lines drawn the tool costs nothing a frame: the overlay and the mending return on the first line. With lines, the overlay
//! projects their points (a few hundred) and the mending checks each point's edge to the next, once a frame while no stroke is under way.

use std::sync::Arc;

use egui::{Color32, Context, Painter, Pos2, Rect, RichText, Stroke};
use glam::Vec3;

use super::BarroApp;
use crate::lines::{self, Line, Purpose};
use crate::surfring::Projector;
use crate::theme::{self, pal};

/// How near the pointer has to be to a line to take it away, in points of the view.
const PICK_PX: f32 = 9.0;

/// The colour a purpose is drawn in: guides cool, seams warm, so which is which can be told at a glance.
pub fn colour(p: Purpose) -> Color32 {
    match p {
        Purpose::Guide => Color32::from_rgb(0x3f, 0xd0, 0xc9),
        Purpose::Seam => Color32::from_rgb(0xff, 0x7a, 0x45),
    }
}

pub struct LinesUi {
    /// What the next line drawn is for.
    pub purpose: Purpose,
    /// Whether the lines are drawn over the model (with the tool in hand they always are).
    pub show: bool,
    /// A drag under way: the points the pointer has passed over.
    drag: Option<Vec<u32>>,
    /// Waypoints put by clicks, and the path along the edges through them so far.
    pending: Vec<u32>,
    path: Vec<u32>,
    /// A line the pointer is over with Alt held (it will be taken away by the click).
    over: Option<usize>,
}

impl Default for LinesUi {
    fn default() -> LinesUi {
        LinesUi { purpose: Purpose::Guide, show: true, drag: None, pending: Vec::new(), path: Vec::new(), over: None }
    }
}

impl LinesUi {
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    fn drop_pending(&mut self) {
        self.pending.clear();
        self.path.clear();
    }
}

impl BarroApp {
    /// How many lines of a purpose the object in hand has.
    pub(super) fn lines_count(&self, p: Purpose) -> usize {
        self.mesh.lines.iter().filter(|l| l.purpose == p).count()
    }

    /// The guide lines as polylines in the object's space, for the quad retopology: none unless the menu has the loops follow them.
    pub(super) fn guide_polylines(&self) -> Vec<Vec<Vec3>> {
        if !self.retopo.follow_guides || self.mesh.lines.is_empty() {
            return Vec::new();
        }
        lines::polylines(&self.mesh.lines, Purpose::Guide, &self.mesh)
    }

    /// Puts the model's lines to `new` as one undo step.
    fn lines_set(&mut self, new: Vec<Line>, name: &str) {
        let before = std::mem::replace(&mut self.mesh.lines, Arc::new(new));
        self.history.push_lines(before, name);
        self.files.changed();
    }

    /// The point of the model under a point of the view: the corner of the triangle the ray meets that is nearest where it lands.
    fn lines_pick(&self, rect: Rect, p: Pos2) -> Option<u32> {
        let (o, d) = self.ray(rect, p);
        let found = if self.objs.reachable(self.objs.active) { self.mesh.raycast(o, d) } else { None };
        let at = self.hit_found(rect, p, o, d, found)?;
        let (_, tri) = found?;
        self.mesh.tris[tri as usize].into_iter().min_by(|&a, &b| (self.mesh.pos[a as usize] - at).length_squared().total_cmp(&(self.mesh.pos[b as usize] - at).length_squared()))
    }

    /// The line nearest a point of the view, if one is within reach.
    fn lines_near(&self, rect: Rect, p: Pos2) -> Option<usize> {
        let proj = Projector::new(&self.ocam(), rect);
        let mut best: Option<(f32, usize)> = None;
        for (i, l) in self.mesh.lines.iter().enumerate() {
            if !l.intact(&self.mesh) {
                continue;
            }
            let pts: Vec<Option<Pos2>> = l.pts.iter().map(|&v| proj.at(self.mesh.pos[v as usize])).collect();
            for w in pts.windows(2) {
                if let [Some(a), Some(b)] = w {
                    let ab = *b - *a;
                    let t = if ab.length_sq() > 0.0 { ((p - *a).dot(ab) / ab.length_sq()).clamp(0.0, 1.0) } else { 0.0 };
                    let d = (*a + ab * t - p).length();
                    if d < PICK_PX && best.is_none_or(|(b, _)| d < b) {
                        best = Some((d, i));
                    }
                }
            }
        }
        best.map(|(_, i)| i)
    }

    /// A press with the Lines tool: Alt takes a line away; otherwise a drag, or a click, begins on the model. False when it missed the model (the view turns).
    pub(super) fn lines_press(&mut self, rect: Rect, p: Pos2, alt: bool) -> bool {
        if self.lines_busy() {
            return true;
        }
        if alt {
            // Alt on a line takes it away; Alt anywhere else is left to the view (an Alt drag may be the camera's).
            let Some(i) = self.lines_near(rect, p) else { return false };
            if !self.editable() {
                return true;
            }
            let mut keep: Vec<Line> = (*self.mesh.lines).clone();
            let gone = keep.remove(i);
            self.lines_set(keep, "Take a line away");
            self.files.say(format!("A {} line taken away", gone.purpose.name().to_lowercase()));
            return true;
        }
        let Some(v) = self.lines_pick(rect, p) else { return false };
        if !self.editable() {
            return true;
        }
        self.lines.drag = Some(vec![v]);
        true
    }

    /// While the button is down, and when it comes up.
    pub(super) fn lines_drag(&mut self, rect: Rect, p: Pos2, down: bool) {
        if down {
            if let Some(v) = self.lines_pick(rect, p)
                && let Some(d) = &mut self.lines.drag
                && d.last() != Some(&v)
            {
                d.push(v);
            }
            return;
        }
        let Some(anchors) = self.lines.drag.take() else { return };
        // A click, not a drag: a waypoint, joined to the last by the shortest path along the edges.
        if anchors.len() < 2 {
            self.lines_waypoint(anchors[0]);
            return;
        }
        self.lines_commit(anchors);
    }

    fn lines_waypoint(&mut self, v: u32) {
        match self.lines.pending.last() {
            None => self.lines.path = vec![v],
            Some(&last) if last == v => {
                // Clicking the last point again ends the line.
                self.lines_finish();
                return;
            }
            Some(&last) => match lines::edge_path(&self.mesh, last, v) {
                Some(p) => self.lines.path.extend(p.into_iter().skip(1)),
                None => {
                    self.files.say("That point isn't joined to the last by the model's edges");
                    return;
                }
            },
        }
        self.lines.pending.push(v);
    }

    /// Ends the line begun with clicks.
    pub(super) fn lines_finish(&mut self) {
        let path = std::mem::take(&mut self.lines.path);
        self.lines.pending.clear();
        if path.len() >= 2 {
            self.lines_commit_path(lines::straighten(path));
        }
    }

    /// Lays a line along points the pointer went over.
    fn lines_commit(&mut self, anchors: Vec<u32>) {
        let pieces = lines::trace(&self.mesh, &anchors);
        if pieces.is_empty() {
            self.files.say("That was too short to be a line");
            return;
        }
        let purpose = self.lines.purpose;
        let mut all: Vec<Line> = (*self.mesh.lines).clone();
        for mut p in pieces {
            self.lines_close(&mut p);
            all.push(Line::new(purpose, p, &self.mesh));
        }
        self.lines_set_checked(all, purpose);
    }

    fn lines_commit_path(&mut self, mut path: Vec<u32>) {
        self.lines_close(&mut path);
        let purpose = self.lines.purpose;
        let mut all: Vec<Line> = (*self.mesh.lines).clone();
        all.push(Line::new(purpose, path, &self.mesh));
        self.lines_set_checked(all, purpose);
    }

    /// A line that ends at, or one edge from, where it began is a loop.
    fn lines_close(&self, path: &mut Vec<u32>) {
        if let (Some(&a), Some(&b)) = (path.first(), path.last())
            && path.len() >= 5
            && a != b
            && lines::Net::links(&self.mesh, b).contains(&a)
        {
            path.push(a);
        }
    }

    fn lines_set_checked(&mut self, all: Vec<Line>, purpose: Purpose) {
        if all.len() > lines::MOST_LINES {
            self.files.say(format!("A model keeps up to {} lines", lines::MOST_LINES));
            return;
        }
        let name = format!("Draw a {} line", purpose.name().to_lowercase());
        self.lines_set(all, &name);
        let n = self.lines_count(purpose);
        self.files.say(format!("{} {}{} on the model", n, purpose.name().to_lowercase(), if n == 1 { "" } else { "s" }));
    }

    /// Whether something else has the window (a stroke, a swap), so a press waits.
    fn lines_busy(&self) -> bool {
        self.active.is_some() || self.swapping()
    }

    /// Once a frame. Nothing to do without lines. Mends the ones a change of topology broke, keys of the tool, and puts a half-made line away when
    /// the tool is put down.
    pub(super) fn lines_frame(&mut self, ctx: &Context) {
        if self.tool != crate::brush::Tool::Lines && (!self.lines.pending.is_empty() || self.lines.drag.is_some()) {
            self.lines.drop_pending();
            self.lines.drag = None;
        }
        if self.tool == crate::brush::Tool::Lines && !ctx.egui_wants_keyboard_input() {
            if !self.lines.pending.is_empty() && ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
                self.lines_finish();
            }
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.lines.drop_pending();
                self.lines.drag = None;
            }
        }
        if self.mesh.lines.is_empty() || self.lines_busy() {
            return;
        }
        if let Some(fixed) = lines::mended(&self.mesh) {
            let (was, now) = (self.mesh.lines.len(), fixed.len());
            self.mesh.lines = Arc::new(fixed);
            self.files.changed();
            if now < was {
                self.files.say(format!("{} of {} lines were dropped where the model changed", was - now, was));
            }
        }
    }

    /// A step that built the model again swaps the lines to the new mesh: each is laid on it by where it ran.
    pub(super) fn lines_carry(&mut self, old: Vec<Line>) {
        let edge = lines::mean_edge(&self.mesh);
        let was = old.len();
        let fixed = lines::resnap(&old, &self.mesh, edge);
        if fixed.len() < was {
            self.files.say(format!("{} of {} lines were dropped: the model is no longer where they ran", was - fixed.len(), was));
        }
        self.mesh.lines = Arc::new(fixed);
    }

    /// The lines drawn over the view. Free with none.
    pub(super) fn lines_paint(&mut self, painter: &Painter, rect: Rect, hover: Option<Pos2>, alt: bool) {
        let pending = !self.lines.path.is_empty() || self.lines.drag.is_some();
        if (self.mesh.lines.is_empty() && !pending) || !(self.lines.show || self.tool == crate::brush::Tool::Lines) {
            return;
        }
        // The pointer over a line with Alt: it is the one the click would take away.
        self.lines.over = if alt && self.tool == crate::brush::Tool::Lines { hover.and_then(|p| self.lines_near(rect, p)) } else { None };
        let cam = self.ocam();
        let proj = Projector::new(&cam, rect);
        let eye = cam.eye();
        let m = &self.mesh;
        let facing = |v: u32| m.nrm.get(v as usize).is_none_or(|n| n.dot(eye - m.pos[v as usize]) > 0.0);
        // Drawn in stretches that face the camera: what is round the back of the model is not drawn through it.
        let draw = |pts: &[u32], col: Color32, width: f32| {
            let mut shapes: Vec<Vec<Pos2>> = Vec::new();
            let mut run: Vec<Pos2> = Vec::new();
            for &v in pts {
                match proj.at(m.pos[v as usize]).filter(|_| facing(v)) {
                    Some(p) => run.push(p),
                    None if run.len() >= 2 => shapes.push(std::mem::take(&mut run)),
                    None => run.clear(),
                }
            }
            if run.len() >= 2 {
                shapes.push(run);
            }
            for s in shapes {
                painter.add(egui::Shape::line(s.clone(), Stroke::new(width + 2.0, Color32::from_black_alpha(110))));
                painter.add(egui::Shape::line(s, Stroke::new(width, col)));
            }
        };
        for (i, l) in m.lines.iter().enumerate() {
            if !l.intact(m) {
                continue;
            }
            let over = self.lines.over == Some(i);
            draw(&l.pts, if over { Color32::WHITE } else { colour(l.purpose) }, if over { 3.5 } else { 2.2 });
        }
        let col = colour(self.lines.purpose);
        let faint = Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 200);
        if !self.lines.path.is_empty() {
            draw(&self.lines.path, faint, 2.2);
            for &v in &self.lines.pending {
                if let Some(p) = proj.at(m.pos[v as usize]).filter(|_| facing(v)) {
                    painter.circle(p, 4.0, col, Stroke::new(1.5, Color32::from_black_alpha(160)));
                }
            }
        }
        if let Some(d) = &self.lines.drag {
            draw(d, faint, 2.2);
        }
    }

    /// The tool's bar: what the next line is for, what is drawn, and what to do with it.
    pub(super) fn lines_bar(&mut self, ui: &mut egui::Ui) {
        let (g, s) = (self.lines_count(Purpose::Guide), self.lines_count(Purpose::Seam));
        for p in [Purpose::Guide, Purpose::Seam] {
            let on = self.lines.purpose == p;
            let tip = match p {
                Purpose::Guide => "Lines that Quad retopology (in the Remesh menu) runs a loop of edges along, so the quads follow a mouth, an eye or a crease you choose",
                Purpose::Seam => "Lines that the unwrap for the bake export (File > Export for baking) cuts along, so no UV chart crosses them: where you want a texture seam",
            };
            // The line's colour goes in a dot before the button: on the picked button's amber fill a coloured word can't be read.
            ui.label(RichText::new("\u{25CF}").color(colour(p)));
            let text = RichText::new(format!("{} lines", p.name()));
            if ui.selectable_label(on, if on { text } else { text.color(pal().text_2) }).on_hover_text(tip).clicked() {
                self.lines.purpose = p;
            }
        }
        ui.label(RichText::new(format!("{g} guide{}, {s} seam{} on this object", if g == 1 { "" } else { "s" }, if s == 1 { "" } else { "s" })).font(theme::medium(11.5)).color(pal().text_3));
        if !self.lines.path.is_empty() && ui.button("Finish").on_hover_text("End the line at the last point you clicked (Enter). Escape drops it").clicked() {
            self.lines_finish();
        }
        if ui.add_enabled(!self.mesh.lines.is_empty(), egui::Button::new("Take the last away")).on_hover_text("Take the newest line off the model (one undo step)").clicked() && self.editable() {
            let mut keep: Vec<Line> = (*self.mesh.lines).clone();
            keep.pop();
            self.lines_set(keep, "Take a line away");
        }
        for p in [Purpose::Guide, Purpose::Seam] {
            if ui.add_enabled(self.lines_count(p) > 0, egui::Button::new(format!("Clear {}s", p.name().to_lowercase()))).on_hover_text(format!("Take every {} line off this object (one undo step)", p.name().to_lowercase())).clicked() && self.editable() {
                let keep: Vec<Line> = self.mesh.lines.iter().filter(|l| l.purpose != p).cloned().collect();
                self.lines_set(keep, &format!("Clear {} lines", p.name().to_lowercase()));
            }
        }
        ui.checkbox(&mut self.lines.show, "Show").on_hover_text("Draw the lines over the model while another tool is in hand too");
        ui.label(RichText::new("Drag on the model to draw, or click points and press Enter. Alt+click a line takes it away").font(theme::medium(11.0)).color(pal().text_3));
    }
}
