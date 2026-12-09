//! The window's side of fitting lids to an eye (`lids.rs`): the **Fit lids to eye** panel (from an object's menu in the Objects panel, or its
//! Lids... button), the worker that finds which points of the object in hand the eye pushes out, and the laying of those moves on the clay.
//!
//! The eye is another object of the scene. Only the points of the object in hand near the eye are copied for the worker (found from the model's
//! pages, so a big head costs the frame no more than a small one), and the eye's own points are carried into the object's space on the worker, which
//! builds a tree of them and asks it for each point's distance and direction. What comes back is laid on the clay a slice a frame, with the points'
//! old places kept, and they are one undo step, the same one a stroke's is.

use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Instant;

use egui::{Align2, Context, RichText};
use glam::Vec3;

use super::BarroApp;
use super::levels::pool;
use crate::brush::Step;
use crate::lids::{self, Params, Surface};
use crate::theme::{self, pal};

/// How many points of a fit are laid on the clay in a frame (the card's normals and upload follow them).
const LAY_PER_FRAME: usize = 10_000;

/// The lids a recipe asked for: each lid's cover and rim, and the tilt of their edges in degrees.
#[derive(Clone, Copy)]
pub struct SkinLids {
    pub upper: Option<lids::Lid>,
    pub lower: Option<lids::Lid>,
    pub tilt: f32,
}

/// What a worker found.
struct Found {
    moves: Vec<(u32, Vec3)>,
    ms: f32,
}

struct Job {
    eye: String,
    rx: Receiver<Found>,
    started: Instant,
}

/// A fit being laid on the clay, and what the points it moved were before.
struct Laying {
    eye: String,
    moves: Vec<(u32, Vec3)>,
    at: usize,
    verts: Vec<u32>,
    old: Vec<Vec3>,
    ms: f32,
}

pub struct Lids {
    /// The floating panel is open.
    pub open: bool,
    /// The eye picked, by its number.
    eye: Option<u64>,
    /// How far from the eye the lids stand, and how far past that they are drawn out to meet the rest, each as a part of the eye's radius.
    clearance: f32,
    reach: f32,
    /// Skin lids over the eyeball, from a recipe's `upper` and `lower` (the panel fits the plain way, so it clears this).
    skin: Option<SkinLids>,
    job: Option<Job>,
    laying: Option<Laying>,
    said: Option<String>,
}

impl Default for Lids {
    fn default() -> Lids {
        Lids { open: false, eye: None, clearance: 0.06, reach: 0.3, skin: None, job: None, laying: None, said: None }
    }
}

impl Lids {
    pub fn busy(&self) -> bool {
        self.job.is_some() || self.laying.is_some()
    }

    /// Drops one under way (a new or opened model). What a fit had laid already stays on the clay, which the new model replaces.
    pub fn cancel(&mut self) {
        self.job = None;
        self.laying = None;
        self.said = None;
    }

    /// What the last fit said it did, once it is done.
    pub fn said(&self) -> Option<&str> {
        self.said.as_deref()
    }
}

impl BarroApp {
    /// The panel opens with this object picked as the eye (from the Objects panel); with none, the first other object whose name says eye, or the first other.
    pub(super) fn lids_offer(&mut self, id: Option<u64>) {
        let others = self.lids_others();
        let pick = id.or(self.lids.eye).filter(|id| others.iter().any(|o| o.1 == *id)).or_else(|| others.iter().find(|o| o.2.to_lowercase().contains("eye")).or(others.first()).map(|o| o.1));
        self.lids.eye = pick;
        self.lids.skin = None;
        self.lids.said = None;
        self.lids.open = true;
    }

    fn lids_others(&self) -> Vec<(usize, u64, String)> {
        (0..self.objs.len()).filter(|&i| i != self.objs.active && self.objs.list[i].parked.is_some()).map(|i| (i, self.objs.list[i].id, self.objs.list[i].name.clone())).collect()
    }

    /// What stops a fit starting.
    fn can_fit_lids(&self) -> Result<usize, &'static str> {
        if let Some(why) = self.objs.why_not() {
            return Err(why);
        }
        if self.swapping() || self.history.busy() || self.mask_tools.busy() || self.active.is_some() {
            return Err("Wait for what's under way to finish");
        }
        let j = self.lids.eye.and_then(|id| self.objs.index_of(id)).filter(|&i| i != self.objs.active && self.objs.list[i].parked.is_some()).ok_or("Pick the eye first")?;
        if self.objs.list[j].parked.as_ref().is_some_and(|s| s.mesh.tris.len() < 4) || self.mesh.tris.len() < 4 {
            return Err("There's too little of the model to fit");
        }
        Ok(j)
    }

    /// The eye's radius in the object in hand's units: half its widest side, scaled by how the eye sits in the object's space.
    fn lids_radius(&self, j: usize) -> f32 {
        let Some(slot) = &self.objs.list[j].parked else { return 0.0 };
        let b = slot.mesh.bounds();
        let to_head = self.object.inverse() * self.objs.list[j].transform;
        (b.max - b.min).max_element() * 0.5 * to_head.matrix3.x_axis.length()
    }

    /// A recipe's fit: this object is the eye, with the sliders as the recipe gave them (the panel's own if it didn't). Says why when it can't start.
    pub(super) fn lids_recipe(&mut self, ctx: &Context, eye: u64, clearance: Option<f32>, reach: Option<f32>, skin: Option<SkinLids>) -> Result<(), &'static str> {
        self.lids.eye = Some(eye);
        self.lids.skin = skin;
        self.lids.clearance = clearance.unwrap_or(self.lids.clearance);
        self.lids.reach = reach.unwrap_or(self.lids.reach);
        self.lids.said = None;
        self.can_fit_lids()?;
        if self.lids_start(ctx) { Ok(()) } else { Err("Barro wouldn't start fitting the lids") }
    }

    /// Starts the fit on a worker. Returns whether it did.
    pub(super) fn lids_start(&mut self, ctx: &Context) -> bool {
        self.lids.said = None;
        let j = match self.can_fit_lids() {
            Ok(j) => j,
            Err(why) => {
                self.files.say(why);
                return false;
            }
        };
        let radius = self.lids_radius(j);
        let params = Params { clearance: self.lids.clearance * radius, reach: self.lids.reach * radius };
        let eye_name = self.objs.list[j].name.clone();
        let to_head = self.object.inverse() * self.objs.list[j].transform;
        let (eye_pos, eye_tris, eye_box) = {
            let m = &self.objs.list[j].parked.as_ref().expect("checked").mesh;
            let b = m.bounds();
            (m.pos.clone(), m.tris.clone(), lids::box_in(b.min, b.max, to_head))
        };
        // The points of the object in hand that could be reached, found through its pages: those inside the eye's box grown by how far the lids reach.
        let skin = self.lids.skin.map(|k| {
            // The eye's own frame in the object's space: it looks along its +Z, with +Y up, so a turned eye takes its lids with it.
            let centre = (eye_box.0 + eye_box.1) * 0.5;
            lids::Skin::new(centre, to_head.transform_vector3(Vec3::Y), to_head.transform_vector3(Vec3::Z), radius, k.upper, k.lower, k.tilt.to_radians())
        });
        let wide = skin.map_or(0.0, |k| k.extent(&params) - radius);
        let margin = Vec3::splat((params.clearance + params.reach).max(wide + 0.01 * radius));
        let (lo, hi) = (eye_box.0 - margin, eye_box.1 + margin);
        let mut points: Vec<(u32, Vec3, f32)> = Vec::new();
        for (p, b) in self.mesh.pages.iter().enumerate() {
            if b.min.cmpgt(hi).any() || b.max.cmplt(lo).any() {
                continue;
            }
            for v in self.mesh.page_range(p) {
                let at = self.mesh.pos[v];
                let free = self.mesh.free(v);
                if free > 0.0 && at.cmpge(lo).all() && at.cmple(hi).all() {
                    points.push((v as u32, at, free));
                }
            }
        }
        // Skin lids are smoothed over the points they move, which needs who is joined to whom: for the points copied only, so it follows the band and not the model.
        let nbrs: Vec<Vec<u32>> = if skin.is_some() { points.iter().map(|p| self.mesh.neighbours(p.0).to_vec()).collect() } else { Vec::new() };
        let (tx, rx) = channel();
        let ctx2 = ctx.clone();
        let started = Instant::now();
        std::thread::spawn(move || {
            let moves = pool().install(|| match skin {
                Some(skin) => lids::fit_skin_relaxed(&points, &nbrs, &skin, &params),
                None => {
                    let pos = lids::into_frame(&eye_pos, to_head);
                    let surface = Surface::of_mesh(&pos, &eye_tris);
                    lids::fit(&points, &surface, &params)
                }
            });
            let _ = tx.send(Found { moves, ms: started.elapsed().as_secs_f32() * 1000.0 });
            ctx2.request_repaint();
        });
        self.lids.job = Some(Job { eye: eye_name, rx, started });
        true
    }

    /// Once a frame: takes what a worker found, lays it on the clay a slice at a time, keeps it as one undo step, and draws the panel.
    pub(super) fn lids_frame(&mut self, ctx: &Context) {
        if let Some(job) = &self.lids.job {
            match job.rx.try_recv() {
                Err(TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(50)),
                Err(TryRecvError::Disconnected) => {
                    self.lids.job = None;
                    self.files.problem = Some("Couldn't fit the lids: something went wrong inside Barro while doing this.\n\nThe model is as it was.".to_string());
                }
                Ok(found) => {
                    let job = self.lids.job.take().expect("just polled");
                    if found.moves.is_empty() {
                        self.lids.said = Some(format!("Nothing of {} is inside {} or too near it", self.objs.current().name, job.eye));
                    } else {
                        let n = found.moves.len();
                        self.lids.laying = Some(Laying { eye: job.eye, moves: found.moves, at: 0, verts: Vec::with_capacity(n), old: Vec::with_capacity(n), ms: found.ms });
                    }
                }
            }
        }
        if let Some(mut l) = self.lids.laying.take() {
            let end = (l.at + LAY_PER_FRAME).min(l.moves.len());
            for &(v, to) in &l.moves[l.at..end] {
                l.verts.push(v);
                l.old.push(self.mesh.pos[v as usize]);
                self.mesh.pos[v as usize] = to;
                self.dirty.note(v);
            }
            l.at = end;
            if l.at < l.moves.len() {
                self.lids.laying = Some(l);
            } else {
                let moved = l.verts.len();
                self.keep_step(Step { verts: l.verts, pos: l.old, ..Step::default() });
                self.history.label(format!("Fit lids to {}", l.eye));
                self.lids.said = Some(format!("{moved} points of {} moved off {} ({:.0} ms)", self.objs.current().name, l.eye, l.ms));
            }
            ctx.request_repaint();
        }
        if self.lids.open {
            let mut open = true;
            egui::Window::new("Fit lids to eye").open(&mut open).collapsible(false).resizable(false).anchor(Align2::RIGHT_TOP, [-16.0 - crate::layout::right_in(ctx), 64.0]).show(ctx, |ui| {
                self.lids_rows(ctx, ui);
            });
            self.lids.open = open;
        }
    }

    fn lids_rows(&mut self, ctx: &Context, ui: &mut egui::Ui) {
        let others = self.lids_others();
        if others.is_empty() {
            ui.label(RichText::new("Lids need two objects: the head and an eye.").color(pal().text_2));
            ui.label(RichText::new("Add an eye with Add > Eye, and put it in the head's socket.").color(pal().text_3));
            return;
        }
        ui.set_min_width(300.0);
        let first = self.objs.current().name.clone();
        let eye_name = others.iter().find(|o| Some(o.1) == self.lids.eye).map(|o| o.2.clone()).unwrap_or_default();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Lids").color(pal().text_2));
            ui.label(RichText::new(&first).font(theme::medium(13.0)).color(pal().text)).on_hover_text("The object in hand: its clay that is inside the eye, or near it, is pushed out");
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new("Eye").color(pal().text_2));
            egui::ComboBox::from_id_salt("lids eye").selected_text(eye_name.clone()).show_ui(ui, |ui| {
                for (_, id, name) in &others {
                    ui.selectable_value(&mut self.lids.eye, Some(*id), name);
                }
            });
        });
        ui.add_space(2.0);
        let percent = |ui: &mut egui::Ui, label: &str, value: &mut f32, max: f32, tip: &str| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(label).color(pal().text_2));
                let slider = egui::Slider::new(value, 0.0..=max).custom_formatter(|v, _| format!("{:.0}%", v * 100.0)).custom_parser(|s| s.trim().trim_end_matches('%').trim().parse::<f64>().ok().map(|v| v / 100.0));
                ui.add(slider).on_hover_text(tip);
            });
        };
        percent(ui, "Clearance", &mut self.lids.clearance, 0.4, "How far the lids stand from the eye's surface, as a part of the eye's radius. The cornea is 4% over the eye, so a little more than that clears it");
        percent(ui, "Reach", &mut self.lids.reach, 1.5, "How far past the clearance the lids are drawn out to meet the clay that stays, as a part of the eye's radius: more is a softer, wider wrap, less a tighter one");
        ui.add_space(2.0);
        let why = self.can_fit_lids().err();
        let busy = self.lids.busy();
        ui.horizontal(|ui| {
            let go = ui.add_enabled(why.is_none() && !busy, egui::Button::new(format!("Fit the lids of {first} to this eye"))).on_hover_text("Pushes the clay inside the eye, or nearer than the clearance, out to the clearance, falling off over the reach. Masked clay stays put. One undo step").on_disabled_hover_text(why.unwrap_or("Working on it"));
            if go.clicked() {
                self.lids_start(ctx);
            }
            if let Some(j) = &self.lids.job {
                ui.label(RichText::new(format!("Working... {:.1} s", j.started.elapsed().as_secs_f32())).color(pal().text_3));
            }
        });
        if let Some(said) = &self.lids.said {
            ui.label(RichText::new(said).color(pal().text_3));
        } else if let Some(why) = why {
            ui.label(RichText::new(why).color(pal().text_3));
        }
    }
}
