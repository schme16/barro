//! The Cut tool's side of the screen: what you've chosen (trim, slice or split; with a lasso, a line or a box; what goes over the
//! hole), the outline while you drag it, and the rows the brush panel and the **Cut** menu show. The cut itself is `cut.rs` and
//! `cutparts.rs`; what runs it on a worker is `app/cut.rs`.

use egui::{Color32, Pos2, Rect};
use glam::{DVec2, Vec2};

use crate::cut::{Polygon, box_polygon, half_plane_polygon};
use crate::cutparts::{Fill, What};
use crate::theme::{self, pal};

/// What you draw.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outline {
    Lasso,
    Line,
    Box,
}

impl Outline {
    pub const ALL: [Outline; 3] = [Outline::Lasso, Outline::Line, Outline::Box];

    pub fn name(self) -> &'static str {
        match self {
            Outline::Lasso => "Lasso",
            Outline::Line => "Line",
            Outline::Box => "Box",
        }
    }

    /// "a lasso", for the names of undo steps.
    pub fn with_a(self) -> &'static str {
        match self {
            Outline::Lasso => "a lasso",
            Outline::Line => "a line",
            Outline::Box => "a box",
        }
    }

    pub fn tip(self) -> &'static str {
        match self {
            Outline::Lasso => "Draw round what to cut. It goes through the whole model, front and back, along the way you look",
            Outline::Line => "Drag a straight line. The side to the right of the way you drag is the one that goes (Alt for the other)",
            Outline::Box => "Drag a box. It goes through the whole model along the way you look",
        }
    }
}

impl What {
    pub const ALL: [What; 3] = [What::Trim, What::Slice, What::Split];

    pub fn name(self) -> &'static str {
        match self {
            What::Trim => "Trim",
            What::Slice => "Slice",
            What::Split => "Split off",
        }
    }

    pub fn tip(self) -> &'static str {
        match self {
            What::Trim => "Takes what's inside the outline away (Alt takes what's outside), and caps the hole",
            What::Slice => "Cuts the model in two along the outline and caps both cuts. They stay in the object, as two pieces",
            What::Split => "Cuts what's inside the outline off as an object of its own (Alt takes what's outside), and caps both cuts",
        }
    }
}

impl Fill {
    pub const ALL: [Fill; 3] = [Fill::Flat, Fill::Even, Fill::Open];

    pub fn name(self) -> &'static str {
        match self {
            Fill::Open => "Leave open",
            Fill::Flat => "Flat cap",
            Fill::Even => "Cap with even triangles",
        }
    }

    pub fn tip(self) -> &'static str {
        match self {
            Fill::Open => "Leave the hole open, to fill it yourself",
            Fill::Flat => "A flat patch over the hole, made of the hole's own points",
            Fill::Even => "A flat patch with points inside it as far apart as the hole's own, so its triangles match the ones round it and a remesh or dynamic topology takes it well",
        }
    }
}

/// An outline just drawn, in points on the screen.
#[derive(Clone, Debug)]
pub struct Drawn {
    pub outline: Outline,
    /// A lasso's points; a line's two ends; a box's two corners.
    pub points: Vec<Vec2>,
}

impl Drawn {
    /// The outline as the cut wants it. `reach` is how far a line's half plane goes, in points (past anything of the model in view).
    pub fn polygon(&self, reach: f64) -> Option<Polygon> {
        let p: Vec<DVec2> = self.points.iter().map(|p| p.as_dvec2()).collect();
        match self.outline {
            Outline::Lasso => Polygon::new(&p),
            Outline::Line => half_plane_polygon(*p.first()?, *p.last()?, reach),
            Outline::Box => box_polygon(*p.first()?, *p.last()?),
        }
    }
}

pub struct CutTool {
    pub what: What,
    pub outline: Outline,
    /// With a trim or a split, whether the inside is what goes (or goes off). Alt, held as the outline is let go, flips it for that cut.
    pub inside: bool,
    pub fill: Fill,
    /// How far apart an even cap's points are, in the hole's mean edge lengths.
    pub spread: f32,
    /// Cut the mirror image too, by the symmetry that's on.
    pub mirror: bool,
    /// Put the caps in a face set of their own.
    pub own_set: bool,
    /// Cut only what the camera sees: the front of the model, and the back is left as it was.
    pub visible_only: bool,
    /// Cap a hole that closes against the model's own open edge too (a bowl's rim, a cloth's border).
    pub cap_open: bool,
    drag: Option<Vec<Pos2>>,
}

impl Default for CutTool {
    fn default() -> CutTool {
        CutTool { what: What::Trim, outline: Outline::Lasso, inside: true, fill: Fill::Even, spread: 1.0, mirror: false, own_set: true, visible_only: false, cap_open: false, drag: None }
    }
}

impl CutTool {
    /// `BARRO_CUT=slice,line,even` opens with those choices (any of trim, slice, split; lasso, line, box; open, flat, even; outside; mirror; visible; capopen), for the bench and the captures.
    pub fn from_env() -> CutTool {
        CutTool::from_words(&std::env::var("BARRO_CUT").unwrap_or_default())
    }

    /// The same words, as a string.
    pub fn from_words(words: &str) -> CutTool {
        let mut t = CutTool::default();
        for word in words.split(',') {
            match word.trim().to_ascii_lowercase().as_str() {
                "trim" => t.what = What::Trim,
                "slice" => t.what = What::Slice,
                "split" => t.what = What::Split,
                "lasso" => t.outline = Outline::Lasso,
                "line" => t.outline = Outline::Line,
                "box" => t.outline = Outline::Box,
                "open" => t.fill = Fill::Open,
                "flat" => t.fill = Fill::Flat,
                "even" => t.fill = Fill::Even,
                "outside" => t.inside = false,
                "mirror" => t.mirror = true,
                "visible" => t.visible_only = true,
                "capopen" => t.cap_open = true,
                _ => {}
            }
        }
        t
    }

    pub fn press(&mut self, p: Pos2) {
        self.drag = Some(vec![p]);
    }

    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn cancel(&mut self) {
        self.drag = None;
    }

    pub fn drag_to(&mut self, p: Pos2) {
        let Some(d) = &mut self.drag else { return };
        match self.outline {
            Outline::Lasso => {
                if d.last().is_none_or(|l| l.distance(p) >= 3.0) {
                    d.push(p);
                }
            }
            _ => {
                d.truncate(1);
                d.push(p);
            }
        }
    }

    /// The drag is over: what was drawn, unless it was too small to mean anything.
    pub fn release(&mut self) -> Option<Drawn> {
        let d = self.drag.take()?;
        let v = |p: &Pos2| Vec2::new(p.x, p.y);
        match self.outline {
            Outline::Lasso if d.len() >= 3 => Some(Drawn { outline: Outline::Lasso, points: d.iter().map(v).collect() }),
            Outline::Line | Outline::Box if d.len() >= 2 && d[0].distance(*d.last().unwrap()) >= 6.0 => {
                let (a, b) = (v(&d[0]), v(d.last().unwrap()));
                if self.outline == Outline::Box && (a - b).abs().min_element() < 3.0 {
                    return None;
                }
                Some(Drawn { outline: self.outline, points: vec![a, b] })
            }
            _ => None,
        }
    }

    /// Whether the side that goes (or goes off) is the inside, with Alt as it is now.
    pub fn removing_inside(&self, alt: bool) -> bool {
        self.inside != alt
    }

    /// The outline being dragged: the part that goes is tinted, and a word says what's about to happen.
    pub fn paint(&self, painter: &egui::Painter, rect: Rect, alt: bool) {
        let Some(d) = &self.drag else { return };
        let (p, col) = (pal(), pal().accent);
        let tint = Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 40);
        let stroke = egui::Stroke::new(1.5, col);
        let painter = painter.with_clip_rect(rect);
        let goes_inside = self.removing_inside(alt);
        let tints = self.what != What::Slice;
        match self.outline {
            Outline::Lasso => {
                let mut pts = d.clone();
                if pts.len() >= 3 {
                    pts.push(pts[0]);
                    if tints && goes_inside {
                        fill(&painter, d, tint);
                    }
                }
                painter.add(egui::Shape::line(pts, stroke));
            }
            Outline::Box if d.len() >= 2 => {
                let r = Rect::from_two_pos(d[0], *d.last().unwrap());
                if tints {
                    if goes_inside {
                        painter.rect_filled(r, 0.0, tint);
                    } else {
                        for side in [Rect::from_min_max(rect.min, Pos2::new(rect.max.x, r.min.y)), Rect::from_min_max(Pos2::new(rect.min.x, r.max.y), rect.max), Rect::from_min_max(Pos2::new(rect.min.x, r.min.y), Pos2::new(r.min.x, r.max.y)), Rect::from_min_max(Pos2::new(r.max.x, r.min.y), Pos2::new(rect.max.x, r.max.y))] {
                            painter.rect_filled(side, 0.0, tint);
                        }
                    }
                }
                painter.rect_stroke(r, 0.0, stroke, egui::StrokeKind::Inside);
            }
            Outline::Line if d.len() >= 2 => {
                let (a, b) = (d[0], *d.last().unwrap());
                if tints && let Some(h) = half_plane_polygon(DVec2::new(a.x as f64, a.y as f64), DVec2::new(b.x as f64, b.y as f64), 6000.0) {
                    let mut pts: Vec<Pos2> = h.pts.iter().map(|q| Pos2::new(q.x as f32, q.y as f32)).collect();
                    if !goes_inside {
                        // The other side: the same quadrilateral turned the other way round the line.
                        let (a, b) = (DVec2::new(a.x as f64, a.y as f64), DVec2::new(b.x as f64, b.y as f64));
                        if let Some(o) = half_plane_polygon(b, a, 6000.0) {
                            pts = o.pts.iter().map(|q| Pos2::new(q.x as f32, q.y as f32)).collect();
                        }
                    }
                    painter.add(egui::Shape::convex_polygon(pts, tint, egui::Stroke::NONE));
                }
                painter.line_segment([a, b], stroke);
            }
            _ => {}
        }
        // What it will do, at the pointer.
        if let Some(at) = d.last() {
            let word = match (self.what, goes_inside) {
                (What::Slice, _) => "Slice".to_string(),
                (w, true) => format!("{} inside", w.name()),
                (w, false) => format!("{} outside", w.name()),
            };
            painter.text(*at + egui::vec2(14.0, 14.0), egui::Align2::LEFT_TOP, word, theme::medium(12.0), p.text);
        }
    }

    /// The choices as rows of buttons, for the brush panel (or a menu): what to do, and what to draw.
    pub fn rows(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            for w in What::ALL {
                ui.selectable_value(&mut self.what, w, w.name()).on_hover_text(w.tip());
            }
        });
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            for o in Outline::ALL {
                ui.selectable_value(&mut self.outline, o, o.name()).on_hover_text(o.tip());
            }
        });
    }
}

/// A filled polygon of any shape (egui fills only convex ones itself), cut into triangles by clipping ears.
fn fill(painter: &egui::Painter, pts: &[Pos2], colour: Color32) {
    let mut q: Vec<DVec2> = pts.iter().map(|p| DVec2::new(p.x as f64, p.y as f64)).collect();
    // The screen's y goes down, so a polygon that's counter-clockwise on the page is clockwise in these numbers.
    let area: f64 = (0..q.len()).map(|i| q[i].perp_dot(q[(i + 1) % q.len()])).sum();
    if area == 0.0 {
        return;
    }
    let mut order: Vec<usize> = (0..q.len()).collect();
    if area < 0.0 {
        order.reverse();
    }
    q.shrink_to_fit();
    let tris = crate::cap::ear_clip_fast(&q, &order);
    let mut mesh = egui::Mesh::default();
    for p in pts {
        mesh.colored_vertex(*p, colour);
    }
    for t in tris {
        mesh.add_triangle(t[0] as u32, t[1] as u32, t[2] as u32);
    }
    painter.add(egui::Shape::mesh(mesh));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lasso_takes_a_point_every_few_points_of_travel() {
        let mut t = CutTool::default();
        t.press(Pos2::new(10.0, 10.0));
        t.drag_to(Pos2::new(11.0, 10.0));
        t.drag_to(Pos2::new(14.0, 10.0));
        t.drag_to(Pos2::new(14.0, 20.0));
        let d = t.release().unwrap();
        assert_eq!(d.points.len(), 3);
        assert!(!t.dragging());
    }

    #[test]
    fn a_click_or_a_sliver_draws_nothing() {
        let mut t = CutTool { outline: Outline::Box, ..CutTool::default() };
        t.press(Pos2::new(10.0, 10.0));
        assert!(t.release().is_none());
        t.press(Pos2::new(10.0, 10.0));
        t.drag_to(Pos2::new(200.0, 11.0));
        assert!(t.release().is_none(), "a box a point and a bit tall isn't one");
        let mut t = CutTool { outline: Outline::Line, ..CutTool::default() };
        t.press(Pos2::new(10.0, 10.0));
        t.drag_to(Pos2::new(12.0, 11.0));
        assert!(t.release().is_none());
    }

    #[test]
    fn alt_takes_the_other_side() {
        let t = CutTool::default();
        assert!(t.removing_inside(false));
        assert!(!t.removing_inside(true));
    }

    #[test]
    fn a_line_is_a_half_plane_on_its_right() {
        let d = Drawn { outline: Outline::Line, points: vec![Vec2::new(100.0, 0.0), Vec2::new(100.0, 400.0)] };
        let p = d.polygon(5000.0).unwrap();
        // Going down the screen, the right hand is towards smaller x.
        assert!(p.contains(DVec2::new(50.0, 200.0)));
        assert!(!p.contains(DVec2::new(150.0, 200.0)));
    }
}
