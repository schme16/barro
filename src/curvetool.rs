//! Editing a curve in the view, for the Tube and the Lathe: the points, which one is picked, what a press, a drag and a let go do, and how it
//! is drawn. The same code serves both: a tube's points sit on the clay or in the air, a lathe's in the plane of its outline (`Hooks::plane`).
//!
//! - A drag that starts away from the curve is the pen: it draws a line, which is put down as points (few, with the bends kept) after
//!   the last one (or before the first, if the first is picked). Starting on the clay it follows the clay; starting off it, it stays in
//!   the air at the depth of the last point (Alt makes one that starts on the clay stay in the air).
//! - A click away from the curve adds one point the same way.
//! - A press on a point picks it and a drag moves it (on the clay it stays on the clay; in the air it moves across the view). Ctrl
//!   and a click takes it away.
//! - A press on the curve between two points puts a new point there, which a drag carries away at once.
//!
//! Nothing here touches the card or the model: the window gives it the few things it needs to know (`Hooks`) each time.

use egui::{Color32, Painter, Pos2, Rect, Stroke};
use glam::{Vec2, Vec3};

use crate::curve::{self, CurvePt};
use crate::rings::{End, Profile};
use crate::theme::pal;

/// How near a press has to be to a point to take it, and to the curve to take that, in points of the view.
pub const HANDLE: f32 = 10.0;
pub const CURVE: f32 = 8.0;
/// How far a pen stroke has to go to be a stroke and not a click.
const STROKE_LEAST: f32 = 6.0;
/// How far a simplified stroke may stray from the line drawn.
const STROKE_FIT: f32 = 3.0;

/// What the window tells the editor about the view and the model.
pub struct Hooks<'a> {
    pub rect: Rect,
    /// A ray through a point of the view, in the space the points are in.
    pub ray: &'a dyn Fn(Pos2) -> (Vec3, Vec3),
    /// Where a point of that space falls on the view, if it's in front of the camera.
    pub project: &'a dyn Fn(Vec3) -> Option<Pos2>,
    /// The clay under a point of the view: where it is and which way it faces.
    pub hit: &'a dyn Fn(Pos2) -> Option<(Vec3, Vec3)>,
    /// Which way the camera looks, and which way is right on the view.
    pub forward: Vec3,
    pub right: Vec3,
    /// Where a point goes in the air when there's no point to go by.
    pub pivot: Vec3,
    /// Pulls a point onto a mirror plane (or the lathe's axis) when it's close to one.
    pub snap: &'a dyn Fn(Vec3) -> Vec3,
    /// The lathe's plane, as a point on it and its normal: every point goes in it.
    pub plane: Option<(Vec3, Vec3)>,
    /// The radius a new point has, and how far it sits off the clay (in radii).
    pub radius: f32,
    pub lift: f32,
    /// How hard the pen is pressing, as a share of the radius (a mouse is a whole one). A stroke's points take it as they go down.
    pub size: f32,
}

enum Drag {
    Point { i: usize, moved: bool },
    Pen { raw: Vec<Pos2>, placed: Vec<(Vec3, bool)>, sizes: Vec<f32>, on_clay: bool },
}

/// What a curve is made into besides its points: the tube's radius, profile, detail and ends, the lathe's segments, turn and
/// caps. It goes in each undo step with the points, so changing one is a step too. (Each of the two editors has its
/// own, and uses its half.)
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Look {
    /// The Radius slider: a new point's radius at full pressure, as a share of the scene's size (so it means the same on any
    /// model), and with the radius locked, the whole tube's.
    pub radius: f32,
    pub profile: Profile,
    pub detail: u32,
    pub start: End,
    pub end: End,
    pub segments: u32,
    pub close_ends: bool,
    /// How far round the lathe goes, in degrees (360 is a whole turn).
    pub sweep: f32,
    /// How far in a trace's edge rounds over, as a share of the scene's size (its thickness is `radius`, the same way).
    pub round: f32,
    /// How far a trace is blown up like a balloon, from 0 (a slab) to 1 (each part as round as it is wide).
    pub puff: f32,
    /// How much the tube narrows along its length, 0 (not at all) to 1 (to a point at the end).
    pub taper: f32,
}

impl Default for Look {
    fn default() -> Look {
        Look { radius: 0.03, profile: Profile::Round, detail: 24, start: End::Round, end: End::Round, segments: 48, close_ends: true, sweep: 360.0, round: 0.04, puff: 0.0, taper: 0.0 }
    }
}

/// A curve as an undo step keeps it.
#[derive(Clone, PartialEq, Debug)]
pub struct State {
    pts: Vec<CurvePt>,
    sel: Option<usize>,
    closed: bool,
    look: Look,
}

impl State {
    /// Whether the curve differs from this, the pick aside.
    pub fn differs(&self, e: &Edit) -> bool {
        self.pts != e.pts || self.closed != e.closed || self.look != e.look
    }
}

#[derive(Default)]
pub struct Edit {
    pub pts: Vec<CurvePt>,
    pub sel: Option<usize>,
    /// The curve goes on from the last point back to the first (a ring). It needs three points to be one.
    pub closed: bool,
    pub look: Look,
    /// Which way the clay faced where the stroke that began the curve went down on it, so a flat profile can lie on it; none for a curve drawn in the air.
    pub lay: Option<Vec3>,
    /// A change in the panel is under way (a slider held down): what it goes on changing is the same step.
    pub gesture: bool,
    drag: Option<Drag>,
    undo: Vec<State>,
    redo: Vec<State>,
}

/// The points of a stroke drawn on the view that keep its shape to within `fit` (Ramer-Douglas-Peucker); always the first and the last.
pub fn simplify(line: &[Pos2], fit: f32) -> Vec<usize> {
    if line.len() <= 2 {
        return (0..line.len()).collect();
    }
    let mut keep = vec![false; line.len()];
    keep[0] = true;
    keep[line.len() - 1] = true;
    let mut todo = vec![(0usize, line.len() - 1)];
    while let Some((a, b)) = todo.pop() {
        let (pa, pb) = (Vec2::new(line[a].x, line[a].y), Vec2::new(line[b].x, line[b].y));
        let ab = pb - pa;
        let len = ab.length();
        let mut far = (0.0f32, a);
        for (k, q) in line.iter().enumerate().take(b).skip(a + 1) {
            let q = Vec2::new(q.x, q.y);
            let d = if len < 1e-6 { (q - pa).length() } else { (ab.x * (q - pa).y - ab.y * (q - pa).x).abs() / len };
            if d > far.0 {
                far = (d, k);
            }
        }
        if far.0 > fit {
            keep[far.1] = true;
            todo.push((a, far.1));
            todo.push((far.1, b));
        }
    }
    (0..line.len()).filter(|&k| keep[k]).collect()
}

/// How much a pen's pressure may stray from a straight run between two kept points before the stroke keeps another point where it strays most.
const PRESSURE_FIT: f32 = 0.12;
/// The most points a stroke is let to keep for its pressure.
const MOST_KEPT: usize = 48;

/// `keep` (the points of a stroke that hold its shape) with the points added where the pen's pressure (`sizes`, a number for each point
/// of the stroke) changes more than a straight run between the kept ones would say, so a stroke drawn with a swell in it keeps its swell.
pub fn with_pressure(mut keep: Vec<usize>, sizes: &[f32]) -> Vec<usize> {
    while keep.len() < MOST_KEPT {
        let mut worst: Option<(f32, usize)> = None;
        for w in keep.windows(2) {
            let (a, b) = (w[0], w[1]);
            for k in a + 1..b {
                let t = (k - a) as f32 / (b - a) as f32;
                let off = (sizes[k] - (sizes[a] + (sizes[b] - sizes[a]) * t)).abs();
                if off > PRESSURE_FIT && worst.is_none_or(|(o, _)| off > o) {
                    worst = Some((off, k));
                }
            }
        }
        let Some((_, k)) = worst else { break };
        let at = keep.partition_point(|&x| x < k);
        keep.insert(at, k);
    }
    keep
}

/// How far a stroke's points in space may stray from a straight run between two kept ones, as a share of the tube's radius.
const SPACE_FIT: f32 = 0.2;
/// The most points a stroke is let to keep for its shape in space.
const MOST_IN_SPACE: usize = 96;

/// `keep` with the points added where the stroke, placed in space (`at`, one for each point of the stroke), strays from a straight run
/// between the kept ones by more than `fit`: a stroke drawn straight across a ball keeps enough points to follow the clay round.
pub fn in_space(mut keep: Vec<usize>, at: &[Vec3], fit: f32) -> Vec<usize> {
    while keep.len() < MOST_IN_SPACE {
        let mut worst: Option<(f32, usize)> = None;
        for w in keep.windows(2) {
            let (a, b) = (at[w[0]], at[w[1]]);
            let ab = b - a;
            for k in w[0] + 1..w[1] {
                let t = if ab.length_squared() < 1e-12 { 0.0 } else { ((at[k] - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) };
                let off = (at[k] - (a + ab * t)).length();
                if off > fit && worst.is_none_or(|(o, _)| off > o) {
                    worst = Some((off, k));
                }
            }
        }
        let Some((_, k)) = worst else { break };
        let i = keep.partition_point(|&x| x < k);
        keep.insert(i, k);
    }
    keep
}

fn v2(p: Pos2) -> Vec2 {
    Vec2::new(p.x, p.y)
}

impl Edit {
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn is_empty(&self) -> bool {
        self.pts.is_empty()
    }

    /// Whether the curve is a ring now: asked for, and with the three points one needs.
    pub fn closed(&self) -> bool {
        self.closed && self.pts.len() >= 3
    }

    /// How many stretches the curve has between points: one fewer than the points, or as many as there are on a ring.
    fn stretches(&self) -> usize {
        if self.closed() { self.pts.len() } else { self.pts.len().saturating_sub(1) }
    }

    pub fn clear(&mut self) {
        if !self.pts.is_empty() {
            self.checkpoint();
        }
        self.pts.clear();
        self.sel = None;
        self.drag = None;
    }

    /// Forgets everything, the undo as well (a new curve in a new place). The look stays for the next one.
    pub fn reset(&mut self) {
        *self = Edit { look: self.look, ..Edit::default() };
    }

    /// A new curve with nothing drawn, and this look.
    pub fn with_look(look: Look) -> Edit {
        Edit { look, ..Edit::default() }
    }

    /// The curve at rest: no point being dragged, no panel change under way (to keep while it is clay).
    pub fn rested(mut self) -> Edit {
        self.drag = None;
        self.gesture = false;
        self
    }

    /// The curve as it is now, to come back to.
    pub fn state(&self) -> State {
        State { pts: self.pts.clone(), sel: self.sel, closed: self.closed, look: self.look }
    }

    fn put(&mut self, s: State) -> State {
        let now = self.state();
        (self.pts, self.sel, self.closed, self.look) = (s.pts, s.sel, s.closed, s.look);
        self.drag = None;
        self.gesture = false;
        now
    }

    /// Keeps the points as they are, to come back to.
    pub fn checkpoint(&mut self) {
        let s = self.state();
        self.keep(s);
    }

    /// Keeps `before` as the step to come back to: the curve was that before a change made elsewhere (in the panel).
    pub fn keep(&mut self, before: State) {
        self.undo.push(before);
        if self.undo.len() > 200 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        let Some(s) = self.undo.pop() else { return false };
        let now = self.put(s);
        self.redo.push(now);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(s) = self.redo.pop() else { return false };
        let now = self.put(s);
        self.undo.push(now);
        true
    }

    /// Takes the picked point away.
    pub fn remove_selected(&mut self) -> bool {
        let Some(i) = self.sel.filter(|&i| i < self.pts.len()) else { return false };
        self.checkpoint();
        self.pts.remove(i);
        self.sel = if self.pts.is_empty() { None } else { Some(i.min(self.pts.len() - 1)) };
        true
    }

    /// Sets the radius of the picked point (or of all of them with none picked).
    pub fn set_radius(&mut self, r: f32) {
        match self.sel.filter(|&i| i < self.pts.len()) {
            Some(i) => self.pts[i].radius = r,
            None => self.pts.iter_mut().for_each(|p| p.radius = r),
        }
    }

    /// Makes every point thicker or thinner together, by `by` (a pen's swell along the curve is kept).
    pub fn scale_radius(&mut self, by: f32) {
        self.pts.iter_mut().for_each(|p| p.radius *= by);
    }

    /// Where a point of the view goes: on the clay when `on_clay` and there is some there; else in the air at the depth of `reference`
    /// (the lathe's plane, when it has one, takes both).
    fn place(&self, h: &Hooks, at: Pos2, reference: Option<Vec3>, on_clay: bool) -> (Vec3, bool) {
        let (o, d) = (h.ray)(at);
        if let Some((origin, normal)) = h.plane {
            let den = d.dot(normal);
            let t = if den.abs() > 1e-6 { (origin - o).dot(normal) / den } else { 0.0 };
            return ((h.snap)(o + d * t), false);
        }
        if on_clay && let Some((p, n)) = (h.hit)(at) {
            return ((h.snap)(p + n * (h.lift * h.radius)), true);
        }
        let through = reference.unwrap_or(h.pivot);
        let den = d.dot(h.forward);
        let t = if den.abs() > 1e-6 { (through - o).dot(h.forward) / den } else { 0.0 };
        ((h.snap)(o + d * t.max(0.0)), false)
    }

    /// The point of the view a control point is drawn at.
    fn screen(&self, h: &Hooks, i: usize) -> Option<Pos2> {
        (h.project)(self.pts[i].p)
    }

    fn handle_at(&self, h: &Hooks, at: Pos2) -> Option<usize> {
        let mut best: Option<(usize, f32)> = None;
        for i in 0..self.pts.len() {
            if let Some(s) = self.screen(h, i) {
                let d = (v2(s) - v2(at)).length();
                if d <= HANDLE && best.is_none_or(|(_, bd)| d < bd) {
                    best = Some((i, d));
                }
            }
        }
        best.map(|b| b.0)
    }

    /// Where on the curve a press at `at` is: the control point it goes after and the point itself, with how far along that stretch.
    fn curve_at(&self, h: &Hooks, at: Pos2) -> Option<(usize, Vec3, f32)> {
        if self.pts.len() < 2 {
            return None;
        }
        const STEPS: usize = 16;
        let line = curve::polyline(&self.pts, STEPS, self.closed());
        let shown: Vec<(usize, Vec2, Vec3, usize)> = line.iter().enumerate().filter_map(|(j, (p, seg))| (h.project)(*p).map(|s| (j, v2(s), *p, *seg))).collect();
        let flat: Vec<Vec2> = shown.iter().map(|s| s.1).collect();
        let (k, d, t) = curve::nearest_on_polyline(&flat, v2(at))?;
        if d > CURVE {
            return None;
        }
        // The two ends of the piece it fell on must be neighbours on the curve (a hidden stretch can leave a gap).
        let (a, b) = (&shown[k], &shown[k + 1]);
        if b.0 != a.0 + 1 {
            return None;
        }
        let seg = a.3.min(self.stretches() - 1);
        let first = line.iter().position(|(_, s)| *s == seg).unwrap_or(0);
        let f = ((a.0 - first) as f32 + t) / STEPS as f32;
        Some((seg, a.2.lerp(b.2, t), f.clamp(0.0, 1.0)))
    }

    /// A press at `at`. True when it was for the curve (a point taken, the curve pressed or a point begun); false leaves it to the caller.
    pub fn press(&mut self, h: &Hooks, at: Pos2, ctrl: bool, alt: bool) -> bool {
        if let Some(i) = self.handle_at(h, at) {
            if ctrl {
                self.sel = Some(i);
                self.remove_selected();
                return true;
            }
            self.checkpoint();
            self.sel = Some(i);
            self.drag = Some(Drag::Point { i, moved: false });
            return true;
        }
        if !ctrl && let Some((seg, p, f)) = self.curve_at(h, at) {
            self.checkpoint();
            let (a, b) = (self.pts[seg], self.pts[(seg + 1) % self.pts.len()]);
            let new = CurvePt { p, radius: a.radius + (b.radius - a.radius) * f, twist: a.twist + (b.twist - a.twist) * f, surface: a.surface && b.surface, sharp: false };
            self.pts.insert(seg + 1, new);
            self.sel = Some(seg + 1);
            self.drag = Some(Drag::Point { i: seg + 1, moved: false });
            return true;
        }
        // The pen: off the clay when the press is, or when Alt says so.
        let on_clay = !alt && h.plane.is_none() && (h.hit)(at).is_some();
        let reference = self.pts.last().map(|p| p.p);
        let (p, surface) = self.place(h, at, reference, on_clay);
        if self.pts.is_empty() {
            self.lay = if on_clay { (h.hit)(at).map(|(_, n)| n) } else { None };
        }
        self.drag = Some(Drag::Pen { raw: vec![at], placed: vec![(p, surface)], sizes: vec![h.size], on_clay });
        true
    }

    /// The pointer moved with the button down.
    pub fn drag_to(&mut self, h: &Hooks, at: Pos2) {
        match self.drag.take() {
            Some(Drag::Point { i, mut moved }) if i < self.pts.len() => {
                let here = self.screen(h, i);
                if moved || here.is_none_or(|s| (v2(s) - v2(at)).length() > 2.0) {
                    moved = true;
                    let old = self.pts[i];
                    let (p, surface) = self.place(h, at, Some(old.p), old.surface);
                    self.pts[i].p = p;
                    self.pts[i].surface = surface;
                }
                self.drag = Some(Drag::Point { i, moved });
            }
            Some(Drag::Pen { mut raw, mut placed, mut sizes, on_clay }) => {
                if raw.last().is_none_or(|l| (v2(*l) - v2(at)).length() >= 2.0) {
                    let reference = placed.last().map(|p| p.0).or(self.pts.last().map(|p| p.p));
                    let (p, surface) = self.place(h, at, reference, on_clay);
                    raw.push(at);
                    placed.push((p, surface));
                    sizes.push(h.size);
                }
                self.drag = Some(Drag::Pen { raw, placed, sizes, on_clay });
            }
            other => self.drag = other,
        }
    }

    /// The button came up. True when the points changed.
    pub fn release(&mut self, h: &Hooks) -> bool {
        match self.drag.take() {
            Some(Drag::Point { moved, .. }) => {
                if !moved {
                    // A press on a point that went nowhere changed nothing, so it isn't a step to undo.
                    if self.undo.last().is_some_and(|s| s.pts == self.pts) {
                        self.undo.pop();
                    }
                    return false;
                }
                true
            }
            Some(Drag::Pen { raw, placed, sizes, .. }) => {
                let travel: f32 = raw.windows(2).map(|w| (v2(w[1]) - v2(w[0])).length()).sum();
                let kept: Vec<(Vec3, bool, f32)> = if travel < STROKE_LEAST {
                    vec![(placed[0].0, placed[0].1, sizes[0])]
                } else {
                    // On the clay the screen's straight line may be a curve in space (across a ball it bows out to the viewer), so points are kept
                    // where the stroke strays from the run between kept ones by more than a share of the radius: else the tube cuts a chord under the clay.
                    let at: Vec<Vec3> = placed.iter().map(|p| p.0).collect();
                    let keep = with_pressure(in_space(simplify(&raw, STROKE_FIT), &at, h.radius * SPACE_FIT), &sizes);
                    keep.into_iter().map(|k| (placed[k].0, placed[k].1, sizes[k])).collect()
                };
                self.add_points(&kept, h.radius);
                true
            }
            None => false,
        }
    }

    /// Puts down points after the last one (before the first, if that's the one picked and there are others), the last of them picked.
    pub fn add_points(&mut self, pts: &[(Vec3, bool, f32)], radius: f32) {
        if pts.is_empty() {
            return;
        }
        self.checkpoint();
        let mut new: Vec<CurvePt> = Vec::with_capacity(pts.len());
        for &(p, surface, size) in pts {
            // Two in the same place are one.
            if new.last().is_some_and(|l| (l.p - p).length() < 1e-6) {
                continue;
            }
            new.push(CurvePt { surface, ..CurvePt::at(p, radius * size) });
        }
        // The stroke goes on at whichever end of the curve it was drawn from, the end of it that's nearer joining the curve.
        if self.sel == Some(0) && self.pts.len() > 1 {
            let join = self.pts[0].p;
            if (new[0].p - join).length() < (new[new.len() - 1].p - join).length() {
                new.reverse();
            }
            self.pts.splice(0..0, new);
            self.sel = Some(0);
        } else {
            if let Some(join) = self.pts.last().map(|l| l.p)
                && (new[new.len() - 1].p - join).length() < (new[0].p - join).length()
            {
                new.reverse();
            }
            self.pts.extend(new);
            self.sel = Some(self.pts.len() - 1);
        }
    }

    /// Draws the curve, its points and the stroke being drawn over the view.
    pub fn paint(&self, painter: &Painter, h: &Hooks) {
        let p = pal();
        let painter = painter.with_clip_rect(h.rect);
        let line = Color32::from_rgb(255, 255, 255);
        let shadow = Color32::from_black_alpha(140);
        // The curve.
        if self.pts.len() >= 2 {
            let pts: Vec<Pos2> = curve::polyline(&self.pts, 12, self.closed()).iter().filter_map(|(q, _)| (h.project)(*q)).collect();
            painter.add(egui::Shape::line(pts.clone(), Stroke::new(3.5, shadow)));
            painter.add(egui::Shape::line(pts, Stroke::new(1.5, line)));
        }
        // How big the picked point's radius is on the view.
        if let Some(i) = self.sel.filter(|&i| i < self.pts.len()) {
            let c = self.pts[i];
            if let (Some(a), Some(b)) = ((h.project)(c.p), (h.project)(c.p + h.right * c.radius)) {
                let r = (v2(a) - v2(b)).length();
                if r > 3.0 {
                    painter.circle_stroke(a, r, Stroke::new(1.0, p.accent.gamma_multiply(0.8)));
                }
            }
        }
        for (i, c) in self.pts.iter().enumerate() {
            let Some(s) = (h.project)(c.p) else { continue };
            let picked = self.sel == Some(i);
            let fill = if picked { p.accent } else if c.surface { Color32::from_rgb(120, 200, 255) } else { Color32::from_rgb(255, 255, 255) };
            painter.circle_filled(s, if picked { 6.5 } else { 5.0 }, fill);
            painter.circle_stroke(s, if picked { 6.5 } else { 5.0 }, Stroke::new(1.5, Color32::from_black_alpha(200)));
            if i == 0 && self.pts.len() > 1 {
                painter.circle_stroke(s, 9.0, Stroke::new(1.0, Color32::from_white_alpha(160)));
            }
        }
        if let Some(Drag::Pen { raw, .. }) = &self.drag {
            if raw.len() >= 2 {
                painter.add(egui::Shape::line(raw.clone(), Stroke::new(3.5, shadow)));
                painter.add(egui::Shape::line(raw.clone(), Stroke::new(1.5, p.accent)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hooks<'a>(ray: &'a dyn Fn(Pos2) -> (Vec3, Vec3), project: &'a dyn Fn(Vec3) -> Option<Pos2>, hit: &'a dyn Fn(Pos2) -> Option<(Vec3, Vec3)>, snap: &'a dyn Fn(Vec3) -> Vec3) -> Hooks<'a> {
        Hooks { rect: Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0)), ray, project, hit, forward: Vec3::NEG_Z, right: Vec3::X, pivot: Vec3::ZERO, snap, plane: None, radius: 0.1, lift: 0.0, size: 1.0 }
    }

    // A flat camera looking down -Z from z = 10: a screen point (x, y) is the world point (x / 100, -y / 100).
    fn ray(p: Pos2) -> (Vec3, Vec3) {
        (Vec3::new(p.x / 100.0, -p.y / 100.0, 10.0), Vec3::NEG_Z)
    }

    fn project(p: Vec3) -> Option<Pos2> {
        Some(Pos2::new(p.x * 100.0, -p.y * 100.0))
    }

    fn nothing(_: Pos2) -> Option<(Vec3, Vec3)> {
        None
    }

    fn same(p: Vec3) -> Vec3 {
        p
    }

    fn click(e: &mut Edit, h: &Hooks, at: Pos2) {
        e.press(h, at, false, false);
        e.release(h);
    }

    #[test]
    fn clicks_add_points_in_the_air_and_a_press_on_one_picks_it() {
        let h = hooks(&ray, &project, &nothing, &same);
        let mut e = Edit::default();
        for x in [100.0, 300.0, 500.0] {
            click(&mut e, &h, Pos2::new(x, 200.0));
        }
        assert_eq!(e.pts.len(), 3);
        assert_eq!(e.sel, Some(2));
        assert!(e.pts.iter().all(|p| !p.surface && (p.radius - 0.1).abs() < 1e-6));
        assert!((e.pts[1].p - Vec3::new(3.0, -2.0, 0.0)).length() < 1e-4, "{:?}", e.pts[1].p);
        // Press on the first: it is picked, and nothing was added.
        click(&mut e, &h, Pos2::new(103.0, 202.0));
        assert_eq!((e.pts.len(), e.sel), (3, Some(0)));
        // Ctrl and click takes one away.
        e.press(&h, Pos2::new(300.0, 200.0), true, false);
        assert_eq!(e.pts.len(), 2);
    }

    #[test]
    fn a_press_on_a_point_and_a_drag_moves_it() {
        let h = hooks(&ray, &project, &nothing, &same);
        let mut e = Edit::default();
        for x in [100.0, 500.0] {
            click(&mut e, &h, Pos2::new(x, 200.0));
        }
        e.press(&h, Pos2::new(500.0, 200.0), false, false);
        e.drag_to(&h, Pos2::new(520.0, 250.0));
        e.drag_to(&h, Pos2::new(540.0, 300.0));
        assert!(e.release(&h));
        assert_eq!(e.pts.len(), 2);
        assert!((e.pts[1].p - Vec3::new(5.4, -3.0, 0.0)).length() < 1e-4);
        // One undo puts it back; another takes the second click back.
        assert!(e.undo());
        assert!((e.pts[1].p - Vec3::new(5.0, -2.0, 0.0)).length() < 1e-4);
        assert!(e.redo());
        assert!((e.pts[1].p - Vec3::new(5.4, -3.0, 0.0)).length() < 1e-4);
    }

    #[test]
    fn a_press_that_goes_nowhere_is_not_an_undo_step() {
        let h = hooks(&ray, &project, &nothing, &same);
        let mut e = Edit::default();
        click(&mut e, &h, Pos2::new(100.0, 200.0));
        let steps = e.undo.len();
        click(&mut e, &h, Pos2::new(101.0, 200.0));
        assert_eq!(e.undo.len(), steps);
    }

    #[test]
    fn a_press_on_the_curve_puts_a_point_in_it_and_a_drag_carries_it_off() {
        let h = hooks(&ray, &project, &nothing, &same);
        let mut e = Edit::default();
        for x in [100.0, 700.0] {
            click(&mut e, &h, Pos2::new(x, 200.0));
        }
        e.pts[0].radius = 0.1;
        e.pts[1].radius = 0.3;
        e.press(&h, Pos2::new(400.0, 203.0), false, false);
        assert_eq!(e.pts.len(), 3);
        assert_eq!(e.sel, Some(1));
        assert!((e.pts[1].radius - 0.2).abs() < 0.02, "radius {}", e.pts[1].radius);
        e.drag_to(&h, Pos2::new(400.0, 100.0));
        e.drag_to(&h, Pos2::new(400.0, 50.0));
        e.release(&h);
        assert!((e.pts[1].p.y - -0.5).abs() < 1e-4, "{:?}", e.pts[1].p);
    }

    #[test]
    fn a_stroke_becomes_a_few_points_and_goes_on_the_end() {
        let h = hooks(&ray, &project, &nothing, &same);
        let mut e = Edit::default();
        click(&mut e, &h, Pos2::new(50.0, 50.0));
        // A line with one bend, 80 points of it.
        e.press(&h, Pos2::new(200.0, 300.0), false, false);
        for k in 1..=40 {
            e.drag_to(&h, Pos2::new(200.0 + k as f32 * 5.0, 300.0));
        }
        for k in 1..=40 {
            e.drag_to(&h, Pos2::new(400.0, 300.0 + k as f32 * 5.0));
        }
        e.release(&h);
        assert_eq!(e.pts.len(), 1 + 3, "{:?}", e.pts.iter().map(|p| p.p).collect::<Vec<_>>());
        assert_eq!(e.sel, Some(3));
        assert!(e.pts[0].p.x < 1.0);
    }

    #[test]
    fn with_the_first_point_picked_a_stroke_goes_on_before_it() {
        let h = hooks(&ray, &project, &nothing, &same);
        let mut e = Edit::default();
        click(&mut e, &h, Pos2::new(400.0, 300.0));
        click(&mut e, &h, Pos2::new(600.0, 300.0));
        click(&mut e, &h, Pos2::new(401.0, 301.0));
        assert_eq!(e.sel, Some(0));
        e.press(&h, Pos2::new(100.0, 100.0), false, false);
        e.drag_to(&h, Pos2::new(200.0, 100.0));
        e.drag_to(&h, Pos2::new(300.0, 100.0));
        e.release(&h);
        assert_eq!(e.pts.len(), 4);
        // The far end of the stroke comes first, so the curve runs on from it into the old one.
        assert!(e.pts[0].p.x < e.pts[1].p.x && e.pts[1].p.x < e.pts[2].p.x);
        assert!((e.pts[2].p - Vec3::new(4.0, -3.0, 0.0)).length() < 1e-4);
    }

    #[test]
    fn on_the_clay_a_stroke_follows_it_and_off_the_clay_it_stays_in_the_air() {
        let hit = |p: Pos2| (p.x < 400.0).then(|| (Vec3::new(p.x / 100.0, -p.y / 100.0, 1.0), Vec3::Z));
        let h = hooks(&ray, &project, &hit, &same);
        let mut e = Edit::default();
        e.press(&h, Pos2::new(100.0, 100.0), false, false);
        e.drag_to(&h, Pos2::new(250.0, 100.0));
        e.drag_to(&h, Pos2::new(500.0, 100.0));
        e.release(&h);
        assert!(e.pts.first().unwrap().surface);
        assert!((e.pts[0].p.z - 1.0).abs() < 1e-4);
        // Off the clay at the start, it never lands on it.
        let mut f = Edit::default();
        f.press(&h, Pos2::new(500.0, 100.0), false, false);
        f.drag_to(&h, Pos2::new(300.0, 100.0));
        f.drag_to(&h, Pos2::new(100.0, 100.0));
        f.release(&h);
        assert!(f.pts.iter().all(|p| !p.surface && p.p.z.abs() < 1e-4));
    }

    #[test]
    fn a_lift_sits_the_point_off_the_clay() {
        let hit = |p: Pos2| Some((Vec3::new(p.x / 100.0, -p.y / 100.0, 1.0), Vec3::Z));
        let mut h = hooks(&ray, &project, &hit, &same);
        h.lift = 1.5;
        let mut e = Edit::default();
        click(&mut e, &h, Pos2::new(100.0, 100.0));
        assert!((e.pts[0].p.z - 1.15).abs() < 1e-4, "{:?}", e.pts[0].p);
    }

    #[test]
    fn the_lathe_plane_holds_every_point() {
        let mut h = hooks(&ray, &project, &nothing, &same);
        h.plane = Some((Vec3::new(0.0, 0.0, 2.0), Vec3::Z));
        let mut e = Edit::default();
        click(&mut e, &h, Pos2::new(100.0, 100.0));
        click(&mut e, &h, Pos2::new(300.0, 400.0));
        assert!(e.pts.iter().all(|p| (p.p.z - 2.0).abs() < 1e-4 && !p.surface));
        assert!((e.pts[1].p.x - 3.0).abs() < 1e-4 && (e.pts[1].p.y - -4.0).abs() < 1e-4);
    }

    #[test]
    fn snapping_pulls_points_onto_the_plane() {
        let snap = |p: Vec3| if p.x.abs() < 0.2 { Vec3::new(0.0, p.y, p.z) } else { p };
        let h = hooks(&ray, &project, &nothing, &snap);
        let mut e = Edit::default();
        click(&mut e, &h, Pos2::new(10.0, 100.0));
        click(&mut e, &h, Pos2::new(300.0, 100.0));
        assert_eq!(e.pts[0].p.x, 0.0);
        assert!(e.pts[1].p.x > 2.9);
    }

    #[test]
    fn removing_and_undoing() {
        let h = hooks(&ray, &project, &nothing, &same);
        let mut e = Edit::default();
        for x in [100.0, 300.0, 500.0] {
            click(&mut e, &h, Pos2::new(x, 200.0));
        }
        e.sel = Some(1);
        assert!(e.remove_selected());
        assert_eq!(e.pts.len(), 2);
        assert_eq!(e.sel, Some(1));
        assert!(e.undo());
        assert_eq!(e.pts.len(), 3);
        e.set_radius(0.4);
        assert!((e.pts[1].radius - 0.4).abs() < 1e-6 && (e.pts[0].radius - 0.1).abs() < 1e-6);
        e.sel = None;
        e.set_radius(0.2);
        assert!(e.pts.iter().all(|p| (p.radius - 0.2).abs() < 1e-6));
        e.pts[0].radius = 0.1;
        e.scale_radius(2.0);
        assert!((e.pts[0].radius - 0.2).abs() < 1e-6 && (e.pts[1].radius - 0.4).abs() < 1e-6);
    }

    #[test]
    fn a_stroke_keeps_the_swell_in_the_pen_pressure() {
        // A straight line of 40 points whose pressure swells in the middle and eases off.
        let sizes: Vec<f32> = (0..40).map(|i| 0.3 + 0.7 * (1.0 - ((i as f32 - 20.0) / 20.0).abs())).collect();
        let keep = with_pressure(vec![0, 39], &sizes);
        assert!(keep.len() >= 3 && keep.len() < 20, "{keep:?}");
        assert!(keep.iter().any(|&k| (15..=25).contains(&k)), "{keep:?}");
        assert!(keep.windows(2).all(|w| w[0] < w[1]));
        // Even pressure keeps nothing extra.
        assert_eq!(with_pressure(vec![0, 39], &[0.7; 40]), vec![0, 39]);
    }

    #[test]
    fn a_pen_stroke_gives_each_point_the_radius_its_pressure_asked_for() {
        let mut e = Edit::default();
        let pts = [(Vec3::new(0.0, 0.0, 0.0), false, 0.25), (Vec3::new(1.0, 0.0, 0.0), false, 1.0), (Vec3::new(2.0, 0.0, 0.0), false, 0.5)];
        e.add_points(&pts, 0.2);
        let r: Vec<f32> = e.pts.iter().map(|p| p.radius).collect();
        assert!((r[0] - 0.05).abs() < 1e-6 && (r[1] - 0.2).abs() < 1e-6 && (r[2] - 0.1).abs() < 1e-6, "{r:?}");
    }

    #[test]
    fn a_press_on_the_closing_stretch_of_a_ring_puts_a_point_between_the_last_and_the_first() {
        let h = hooks(&ray, &project, &nothing, &same);
        let mut e = Edit::default();
        for p in [(100.0, 100.0), (500.0, 100.0), (500.0, 400.0)] {
            click(&mut e, &h, Pos2::new(p.0, p.1));
        }
        e.closed = true;
        assert!(e.closed());
        // The line from (500, 400) back to (100, 100) passes (300, 250).
        assert!(e.press(&h, Pos2::new(300.0, 250.0), false, false));
        e.release(&h);
        assert_eq!(e.pts.len(), 4);
        assert_eq!(e.sel, Some(3));
    }

    #[test]
    fn the_look_and_the_ring_go_back_with_the_points_and_a_reset_keeps_the_look() {
        let h = hooks(&ray, &project, &nothing, &same);
        let mut e = Edit::default();
        for x in [100.0, 300.0, 500.0] {
            click(&mut e, &h, Pos2::new(x, 300.0));
        }
        let before = e.state();
        e.look.profile = Profile::Flat;
        e.closed = true;
        assert!(before.differs(&e));
        e.keep(before);
        assert!(e.undo());
        assert_eq!((e.look.profile, e.closed), (Profile::Round, false));
        assert!(e.redo());
        assert_eq!((e.look.profile, e.closed), (Profile::Flat, true));
        e.reset();
        assert!(e.pts.is_empty() && !e.can_undo() && e.look.profile == Profile::Flat);
    }

    #[test]
    fn a_stroke_straight_on_the_screen_across_a_ball_keeps_points_round_the_clay() {
        // Straight on the screen, so the screen's fit keeps only its ends; in space it runs over a ball of radius 1, a quarter turn.
        let at: Vec<Vec3> = (0..=40).map(|k| { let a = k as f32 / 40.0 * std::f32::consts::FRAC_PI_2; Vec3::new(a.sin(), 0.0, a.cos()) }).collect();
        let raw: Vec<Pos2> = at.iter().map(|p| Pos2::new(p.x * 100.0, 0.0)).collect();
        let flat = simplify(&raw, STROKE_FIT);
        assert_eq!(flat, vec![0, 40]);
        let keep = in_space(flat, &at, 0.03 * SPACE_FIT);
        // Every point of the stroke is within the fit of the run between the kept ones round it, so a tube of radius 0.03 doesn't sink.
        for w in keep.windows(2) {
            let (a, b) = (at[w[0]], at[w[1]]);
            for p in &at[w[0]..=w[1]] {
                let t = ((*p - a).dot(b - a) / (b - a).length_squared()).clamp(0.0, 1.0);
                assert!((*p - (a + (b - a) * t)).length() <= 0.03 * SPACE_FIT + 1e-5);
            }
        }
        assert!(keep.len() > 4 && keep.len() <= 41, "{} kept", keep.len());
        // A stroke that is straight in space keeps just its ends.
        let line: Vec<Vec3> = (0..=20).map(|k| Vec3::new(k as f32 * 0.1, 0.0, 0.0)).collect();
        assert_eq!(in_space(vec![0, 20], &line, 0.01), vec![0, 20]);
    }

    #[test]
    fn simplify_keeps_the_ends_and_the_bends() {
        let line: Vec<Pos2> = (0..=20).map(|k| Pos2::new(k as f32 * 10.0, 0.0)).chain((1..=20).map(|k| Pos2::new(200.0, k as f32 * 10.0))).collect();
        assert_eq!(simplify(&line, 3.0), vec![0, 20, 40]);
        assert_eq!(simplify(&line[..2], 3.0), vec![0, 1]);
    }
}
