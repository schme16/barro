//! The skin's weight view and weight brush. The view tints the clay by how much one bone holds each point (blue none, through green and yellow, to red
//! all of it), so you can see where a bone's reach ends; with the brush on it is the bone of the lit joint, and without it the bone under the pointer.
//! The brush adds a bone's share to the points under it (or takes it away), walking the surface so a hand held against a thigh stays the hand's, and
//! the other shares give way so each point's four still add up. A stroke can be undone from the panel. The maths is in `skeleton.rs` (`paint_words`),
//! GPU-free; the card is sent one number a point (`Renderer::pose_weights`) and, as the brush works, only the pages it changed.

use std::collections::HashMap;
use std::sync::Arc;

use egui::{Pos2, Rect};
use rayon::prelude::*;

use super::BarroApp;
use crate::geodesic::Reach;
use crate::mesh::PAGE;
use crate::pose::Skin;
use crate::skeleton::{paint_words, weight_of};

/// The most strokes the panel can take back.
const UNDO_STROKES: usize = 24;

struct Stroke {
    last: Pos2,
    /// Each point the stroke touched, as it was before.
    before: HashMap<u32, [u32; 2]>,
}

pub struct Paint {
    /// The weight view is on: the clay is tinted by one bone's shares.
    pub view: bool,
    /// The brush is on (with the view): a press and drag adds the lit joint's bone to the points under it.
    pub brush: bool,
    /// The brush takes the bone's share away instead of adding it.
    pub remove: bool,
    /// The brush's radius in points of the view, and how much of a share a dab moves at its middle.
    pub radius: f32,
    pub strength: f32,
    /// Which bone is tinted, and the number of the weights the card holds (it is sent them again when this changes).
    bone: Option<usize>,
    serial: u64,
    data: Vec<f32>,
    /// Pages of `data` the brush has changed since the card was last sent them.
    dirty: Vec<usize>,
    /// The skin changed behind the view's back (a new skin, a stroke undone): its numbers are worked out again.
    pub(super) stale: bool,
    stroke: Option<Stroke>,
    undo: Vec<Vec<(u32, [u32; 2])>>,
}

impl Default for Paint {
    fn default() -> Paint {
        Paint { view: false, brush: false, remove: false, radius: 38.0, strength: 0.25, bone: None, serial: 0, data: Vec::new(), dirty: Vec::new(), stale: true, stroke: None, undo: Vec::new() }
    }
}

impl Paint {
    /// Whether a press in the view is the brush's.
    pub fn on(&self) -> bool {
        self.view && self.brush
    }

    /// The settings the panel holds, with the skin's numbers and strokes left behind (for a new skeleton).
    pub fn keep_choices(self) -> Paint {
        Paint { view: self.view, brush: self.brush, remove: self.remove, radius: self.radius, strength: self.strength, ..Paint::default() }
    }

    pub fn stale(&mut self) {
        self.stale = true;
    }

    pub fn strokes(&self) -> usize {
        self.undo.len()
    }

    /// What the card is to be sent while the view is on: one number a point.
    pub fn weights(&self) -> Option<(u64, &[f32])> {
        (self.view && !self.data.is_empty()).then_some((self.serial, self.data.as_slice()))
    }

    /// The pages to send again, once.
    pub fn take_dirty(&mut self) -> Vec<(usize, &[f32])> {
        let mut pages = std::mem::take(&mut self.dirty);
        pages.sort_unstable();
        pages.dedup();
        let data = &self.data;
        pages.into_iter().map(|p| (p, &data[p * PAGE..((p + 1) * PAGE).min(data.len())])).collect()
    }

    fn refill(&mut self, skin: &Skin, bone: usize, n: usize) {
        let mut data = vec![0.0f32; n];
        data.par_chunks_mut(PAGE).enumerate().for_each(|(p, out)| {
            for (k, w) in out.iter_mut().enumerate() {
                *w = weight_of(skin, p * PAGE + k, bone as u8);
            }
        });
        self.data = data;
        self.bone = Some(bone);
        self.stale = false;
        self.dirty.clear();
        static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1 << 50);
        self.serial = SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

impl BarroApp {
    /// The bone the brush works for: the one that ends at the lit joint (or, for a root, the first that starts there).
    pub(super) fn skel_lit_bone(&self) -> Option<usize> {
        let s = &self.gizmo.skel.skel;
        let j = s.selected?;
        let bones = s.bone_joints();
        bones.iter().position(|&b| b == j).or_else(|| bones.iter().position(|&b| s.joints[b].parent == Some(j)))
    }

    /// The bone most of the point under `p` follows.
    fn skel_bone_under(&self, skin: &Skin, rect: Rect, p: Pos2) -> Option<usize> {
        let (o, d) = self.ray(rect, p);
        let (t, tri) = self.mesh.raycast(o, d)?;
        let at = o + d * t;
        let v = self.mesh.tris[tri as usize].into_iter().min_by(|&a, &b| self.mesh.pos[a as usize].distance_squared(at).total_cmp(&self.mesh.pos[b as usize].distance_squared(at)))? as usize;
        let (ids, ws) = (skin.words[v * 2].to_le_bytes(), skin.words[v * 2 + 1].to_le_bytes());
        (0..4).filter(|&k| ws[k] > 0).max_by_key(|&k| ws[k]).map(|k| ids[k] as usize)
    }

    /// Every frame with the gizmo on: keeps the weight view's numbers right for the bone it shows, and carries a brush stroke along.
    pub(super) fn skel_paint_frame(&mut self, ctx: &egui::Context, rect: Rect) {
        if !self.gizmo.skel.paint.view || !self.skel_shown() {
            self.gizmo.skel.paint.stroke = None;
            return;
        }
        let Some((skin, _)) = self.skel_ready() else {
            // The view needs the skin: it is made now (on the worker) when joints are there and nothing else is making it.
            if self.skel_mine() && self.gizmo.skel.skel.bone_joints().len() > 0 && !self.gizmo.skel.working() && !self.gizmo.posing() {
                self.skel_bind();
            }
            return;
        };
        let n = self.mesh.pos.len();
        let (down, pos) = ctx.input(|i| (i.pointer.button_down(egui::PointerButton::Primary), i.pointer.latest_pos()));
        let hovering = pos.filter(|p| rect.contains(*p) && !self.gizmo.over);
        // Which bone is shown: the lit joint's with the brush on, the one under the pointer without it (and while a stroke is down, the same one).
        let want = if self.gizmo.skel.paint.brush {
            self.skel_lit_bone()
        } else if self.gizmo.skel.paint.stroke.is_none() {
            hovering.and_then(|p| self.skel_bone_under(&skin, rect, p)).or(self.gizmo.skel.paint.bone)
        } else {
            self.gizmo.skel.paint.bone
        };
        let Some(bone) = want else { return };
        let pt = &mut self.gizmo.skel.paint;
        if pt.stale || pt.bone != Some(bone) || pt.data.len() != n {
            pt.refill(&skin, bone, n);
            ctx.request_repaint();
        }
        // Let go of the skin before a dab changes it: while this frame holds a share of it, the dab would have to copy the lot first.
        drop(skin);
        if pt.stroke.is_some() {
            if down {
                if let Some(p) = hovering {
                    self.skel_paint_to(rect, p);
                }
                ctx.request_repaint();
            } else {
                self.skel_paint_end();
            }
        }
    }

    /// A press with the brush on: starts a stroke with a dab where it landed.
    pub(super) fn skel_paint_press(&mut self, rect: Rect, p: Pos2) -> bool {
        if self.skel_lit_bone().is_none() {
            self.files.say("Light a joint first (click one with the brush off, or take it from Bone in the panel): the brush paints that joint's bone.");
            return true;
        }
        if self.gizmo_blocked_for_skeleton() {
            return true;
        }
        if self.skel_ready().is_none() {
            self.skel_bind();
            return true;
        }
        self.gizmo.skel.paint.stroke = Some(Stroke { last: p, before: HashMap::new() });
        self.weight_dab(rect, p);
        true
    }

    /// Dabs from where the stroke last was to `p`, close enough together to run into a line.
    fn skel_paint_to(&mut self, rect: Rect, p: Pos2) {
        let Some(last) = self.gizmo.skel.paint.stroke.as_ref().map(|s| s.last) else { return };
        let gap = (self.gizmo.skel.paint.radius * 0.3).max(2.0);
        let steps = (((p - last).length() / gap).floor() as usize).min(24);
        for k in 1..=steps {
            self.weight_dab(rect, last + (p - last) * (k as f32 / steps as f32));
        }
        if steps > 0
            && let Some(s) = &mut self.gizmo.skel.paint.stroke
        {
            s.last = p;
        }
    }

    fn skel_paint_end(&mut self) {
        if let Some(s) = self.gizmo.skel.paint.stroke.take()
            && !s.before.is_empty()
        {
            let pt = &mut self.gizmo.skel.paint;
            pt.undo.push(s.before.into_iter().collect());
            if pt.undo.len() > UNDO_STROKES {
                pt.undo.remove(0);
            }
            self.files.changed();
        }
    }

    /// One dab at the view's point `p`: the brush's ball on the clay there, its radius the brush's size in points of the view at that depth.
    fn weight_dab(&mut self, rect: Rect, p: Pos2) {
        let Some(bone) = self.gizmo.skel.paint.bone else { return };
        let (o, d) = self.ray(rect, p);
        let Some((t, _)) = self.mesh.raycast(o, d) else { return };
        let centre = o + d * t;
        let (o2, d2) = self.ray(rect, p + egui::vec2(self.gizmo.skel.paint.radius, 0.0));
        let radius = ((o2 + d2 * t) - centre).length().max(1e-6);
        let pages = self.mesh.pages_near(centre, radius);
        let reach = Reach::walk(&self.mesh, &pages, centre, radius);
        let strength = self.gizmo.skel.paint.strength * if self.gizmo.skel.paint.remove { -1.0 } else { 1.0 };
        let mesh = &self.mesh;
        // The points the brush reaches, and how much of the dab each takes (a smooth fall to the edge).
        let hits: Vec<(u32, f32)> = pages
            .par_iter()
            .flat_map_iter(|&pg| {
                let reach = &reach;
                mesh.page_range(pg).filter_map(move |v| {
                    if !mesh.alive(v) || mesh.hide.vert(v) {
                        return None;
                    }
                    let air = mesh.pos[v].distance(centre);
                    if air >= radius {
                        return None;
                    }
                    let along = reach.reach_of(v, air)?;
                    let x = (along / radius).clamp(0.0, 1.0);
                    let fall = (1.0 - x * x).powi(2);
                    (fall > 0.01).then_some((v as u32, fall))
                })
            })
            .collect();
        let st = &mut self.gizmo.skel;
        let (Some(bound), pt) = (st.bound.as_mut(), &mut st.paint) else { return };
        let skin = Arc::make_mut(&mut bound.skin);
        for (v, fall) in hits {
            let v = v as usize;
            let old = [skin.words[v * 2], skin.words[v * 2 + 1]];
            let new = paint_words(old, bone as u8, strength * fall);
            if new != old {
                if let Some(s) = &mut pt.stroke {
                    s.before.entry(v as u32).or_insert(old);
                }
                skin.words[v * 2] = new[0];
                skin.words[v * 2 + 1] = new[1];
                if pt.data.len() > v {
                    pt.data[v] = weight_of(skin, v, bone as u8);
                    pt.dirty.push(v / PAGE);
                }
            }
        }
    }

    /// Takes back the last stroke of the brush.
    pub(super) fn skel_paint_undo(&mut self) {
        let Some(before) = self.gizmo.skel.paint.undo.pop() else { return };
        let Some(bound) = self.gizmo.skel.bound_mut() else { return };
        let skin = Arc::make_mut(&mut bound.skin);
        for (v, w) in before {
            skin.words[v as usize * 2] = w[0];
            skin.words[v as usize * 2 + 1] = w[1];
        }
        self.gizmo.skel.paint.stale();
        self.files.changed();
    }
}
