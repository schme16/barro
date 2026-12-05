//! The window's side of drain hole suggestions (`printdrain.rs` is the work), at the bottom of the **Hollow** panel: after a model is hollow, **Find
//! cavities** looks (on a worker) for each cavity nothing reaches and suggests two holes for the way the model stands, one at its lowest place
//! to drain and one at its highest to let air in. They're shown on the model as markers: tick to keep one, **Move** it with a click on the surface,
//! and **Drill** cuts the ones kept (one undo step). A cavity that has no hole is a warning, in the panel and on the model.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use egui::{Align2, Color32, Context, Pos2, Rect, RichText, Stroke};
use glam::{Vec3, Vec4};

use super::BarroApp;
use super::levels::pool;
use super::printfix::{FixOut, Given};
use crate::cutparts::Input;
use crate::hollow::Drain;
use crate::io::Progress;
use crate::printdrain::{self, Found};
use crate::remesh::{Ctl, Stop};
use crate::theme::{self, pal};

struct Mark {
    cavity: usize,
    vent: bool,
    drain: Drain,
    depth: f32,
    on: bool,
}

type Made = Result<(Found, Arc<Vec<[u32; 3]>>, Vec3), Stop>;

#[derive(Default)]
pub struct DrainUi {
    job: Option<(Receiver<Made>, Progress)>,
    marks: Vec<Mark>,
    /// What was said of each cavity, and how many there are.
    cavities: Vec<(f32, Option<String>, usize)>,
    looked: bool,
    tris: Option<Arc<Vec<[u32; 3]>>>,
    /// The marker a click on the surface moves.
    moving: Option<usize>,
    /// For the captures: look once the model is hollow, and drill what's found.
    pub auto_find: Option<u32>,
    pub auto_drill: bool,
    pub last_ms: Option<f32>,
}

impl DrainUi {
    /// `BARRO_HOLLOW=2+go+suggest+drill`: look for cavities once the hollow is done, and drill what's found, for the captures.
    pub fn from_env() -> DrainUi {
        let mut d = DrainUi::default();
        if let Ok(v) = std::env::var("BARRO_HOLLOW") {
            for word in v.split('+') {
                match word {
                    "suggest" => d.auto_find = Some(60),
                    "drill" => d.auto_drill = true,
                    _ => {}
                }
            }
        }
        d
    }

    pub fn clear(&mut self) {
        self.marks.clear();
        self.cavities.clear();
        self.looked = false;
        self.moving = None;
        self.tris = None;
    }
}

impl BarroApp {
    /// A click on the surface while a marker is being moved. Returns whether it took the click.
    pub(super) fn drain_press(&mut self, rect: Rect, p: Pos2) -> bool {
        let Some(i) = self.drains.moving else { return false };
        let (o, d) = self.ray(rect, p);
        if let Some((t, tri)) = self.mesh.raycast(o, d) {
            let [a, b, c] = self.mesh.tris[tri as usize].map(|v| self.mesh.pos[v as usize]);
            let mut n = (b - a).cross(c - a).normalize_or_zero();
            if n.dot(d) > 0.0 {
                n = -n;
            }
            if let Some(m) = self.drains.marks.get_mut(i) {
                m.drain = Drain { at: o + d * t, normal: n };
                m.on = true;
            }
        }
        self.drains.moving = None;
        true
    }

    fn drain_start(&mut self, ctx: &Context) {
        if self.drains.job.is_some() {
            return;
        }
        if let Err(why) = self.can_fix() {
            self.files.say(why);
            return;
        }
        let snap = self.snapshot_active();
        let up = (self.object.matrix3.inverse() * Vec3::Y).normalize_or_zero();
        let radius = self.printcut.drain_mm * 0.5 / self.mm_per_unit();
        let progress = Progress::default();
        let (p, ctx2) = (progress.clone(), ctx.clone());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pool().install(|| {
                    let scene = snap.into_scene();
                    let say = |f: f32| {
                        p.set(f);
                        ctx2.request_repaint();
                    };
                    let cancel = std::sync::atomic::AtomicBool::new(false);
                    let found = printdrain::find(&scene.pos, &scene.tris, up, radius, &Ctl { say: &say, cancel: &cancel })?;
                    Ok((found, scene.tris.clone(), up))
                })
            }));
            let done: Made = done.unwrap_or_else(|_| Err(Stop::Failed("something went wrong inside Barro while doing this".to_string())));
            let _ = tx.send(done);
            ctx2.request_repaint();
        });
        self.drains.job = Some((rx, progress));
    }

    /// Once a frame: takes what the worker found, forgets it when the model changes, and does what the captures asked for.
    pub(super) fn drain_frame(&mut self, ctx: &Context) {
        if let Some((rx, _)) = &self.drains.job {
            match rx.try_recv() {
                Err(TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
                Err(TryRecvError::Disconnected) => self.drains.job = None,
                Ok(result) => {
                    self.drains.job = None;
                    match result {
                        Err(Stop::Cancelled) => {}
                        Err(Stop::Failed(why)) => self.files.problem = Some(format!("Couldn't look for cavities: {why}.")),
                        Ok((found, tris, _)) if Arc::ptr_eq(&tris, &self.mesh.tris) => {
                            self.drains.clear();
                            self.drains.last_ms = Some(found.ms);
                            for (i, c) in found.cavities.iter().enumerate() {
                                self.drains.cavities.push((c.volume, c.warning.clone(), c.openings));
                                for h in &c.holes {
                                    self.drains.marks.push(Mark { cavity: i, vent: h.vent, drain: h.drain, depth: h.depth, on: true });
                                }
                            }
                            self.drains.looked = true;
                            self.drains.tris = Some(tris);
                            let n = found.cavities.len();
                            self.files.say(if n == 0 { "No sealed cavity: nothing needs a drain hole".to_string() } else { format!("{n} sealed {}: holes suggested", if n == 1 { "cavity" } else { "cavities" }) });
                        }
                        Ok(_) => {}
                    }
                }
            }
        }
        if self.drains.tris.as_ref().is_some_and(|t| !Arc::ptr_eq(t, &self.mesh.tris)) {
            self.drains.clear();
        }
        if let Some(left) = self.drains.auto_find {
            if left > 0 {
                self.drains.auto_find = Some(left - 1);
                ctx.request_repaint();
            } else if self.can_fix().is_ok() && !self.mesh_new && !self.printcut.hollowing() {
                self.drains.auto_find = None;
                self.drain_start(ctx);
            }
        }
        if self.drains.auto_drill && self.drains.looked && self.drains.job.is_none() && self.can_fix().is_ok() {
            self.drains.auto_drill = false;
            self.drain_drill(ctx);
        }
    }

    fn drain_drill(&mut self, ctx: &Context) {
        let holes: Vec<Drain> = self.drains.marks.iter().filter(|m| m.on).map(|m| m.drain).collect();
        if holes.is_empty() {
            return;
        }
        let radius = self.printcut.drain_mm * 0.5 / self.mm_per_unit();
        let mm = self.mm_per_unit();
        self.fix_start(
            ctx,
            "Drill drain holes",
            "",
            Box::new(move |g: &Given<'_>, ctl: &Ctl<'_>| {
                let s = g.scene;
                let d = printdrain::drill(&Input { pos: &s.pos, tris: &s.tris, mask: g.mask, hidden: &[], sets: &[] }, &holes, radius, ctl)?;
                let left = if d.missed.is_empty() { String::new() } else { format!(", {} left out (they met no cavity)", d.missed.len()) };
                Ok(FixOut { main: d.part, piece: None, extras: Vec::new(), say: format!("Drilled {} drain holes {:.1} mm across{left}", d.drilled, radius * 2.0 * mm) })
            }),
        );
    }

    /// The bottom of the Hollow panel.
    pub(super) fn drain_section(&mut self, ui: &mut egui::Ui, ctx: &Context) {
        let p = pal();
        ui.add_space(6.0);
        ui.separator();
        ui.label(RichText::new("Drain holes for a hollow model").font(theme::semibold(12.5)).color(p.text));
        ui.label(RichText::new("Finds each cavity no hole reaches and suggests two: one at the lowest place to drain it and one at the highest to let air in, for the way it stands in the view.").font(theme::medium(11.5)).color(p.text_3));
        let can = self.can_fix().is_ok();
        let busy = self.drains.job.as_ref().map(|j| j.1.get());
        ui.horizontal(|ui| {
            if ui.add_enabled(can && busy.is_none(), egui::Button::new("Find cavities")).on_hover_text("Looks at a copy of the model on a worker. A cavity is a surface inside the model that faces into it, with no hole to the outside").clicked() {
                self.drain_start(ctx);
            }
            if let Some(f) = busy {
                ui.label(RichText::new(format!("Looking {:.0}%", f * 100.0)).font(theme::mono(12.0)).color(p.text_2));
            }
        });
        if !self.drains.looked {
            return;
        }
        let mm = self.mm_per_unit();
        if self.drains.cavities.is_empty() {
            ui.label(RichText::new("No sealed cavity. Either the model is solid or every cavity already has a hole.").color(p.text_2));
            return;
        }
        let sealed = self.drains.cavities.iter().filter(|c| c.2 == 0).count();
        let have = self.drains.cavities.len() - sealed;
        if sealed > 0 {
            ui.label(RichText::new(format!("{sealed} sealed {} with no hole: resin would be trapped inside.", if sealed == 1 { "cavity" } else { "cavities" })).color(p.warn));
        }
        if have > 0 {
            ui.label(RichText::new(format!("{have} {} with a hole already but not a second: one more is suggested, so air can come in as the resin goes out.", if have == 1 { "cavity" } else { "cavities" })).color(p.text_2));
        }
        let mut move_to = None;
        let mut drill = false;
        for ci in 0..self.drains.cavities.len() {
            let (volume, warning, _) = self.drains.cavities[ci].clone();
            let cm3 = volume * mm * mm * mm / 1000.0;
            ui.label(RichText::new(format!("Cavity {} holds {:.1} cm\u{b3}", ci + 1, cm3)).font(theme::medium(12.0)).color(p.text));
            if let Some(w) = warning {
                ui.label(RichText::new(w).font(theme::medium(11.5)).color(p.warn));
            }
            for i in 0..self.drains.marks.len() {
                if self.drains.marks[i].cavity != ci {
                    continue;
                }
                let vent = self.drains.marks[i].vent;
                let depth = self.drains.marks[i].depth * mm;
                let mut on = self.drains.marks[i].on;
                ui.horizontal(|ui| {
                    ui.checkbox(&mut on, if vent { "Vent, highest place" } else { "Drain, lowest place" }).on_hover_text("Tick to keep it. It runs straight through the wall, so it is as short as the model lets it be");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let moving = self.drains.moving == Some(i);
                        if ui.selectable_label(moving, "Move").on_hover_text("Then click on the surface where it should go").clicked() {
                            move_to = Some(if moving { None } else { Some(i) });
                        }
                        ui.label(RichText::new(format!("{depth:.1} mm")).font(theme::mono(11.5)).color(p.text_2)).on_hover_text("How far the hole runs through the wall");
                    });
                });
                self.drains.marks[i].on = on;
            }
        }
        if let Some(m) = move_to {
            self.drains.moving = m;
        }
        let n = self.drains.marks.iter().filter(|m| m.on).count();
        if ui.add_enabled(can && n > 0, egui::Button::new(format!("Drill {n} {}", if n == 1 { "hole" } else { "holes" }))).on_hover_text("Cuts the ticked holes through the wall into the cavity. One undo step; a model with levels drops them").clicked() {
            drill = true;
        }
        if drill {
            self.drain_drill(ctx);
        }
        if let Some(ms) = self.drains.last_ms {
            ui.label(RichText::new(format!("Looked in {ms:.0} ms")).font(theme::mono(11.0)).color(p.text_3));
        }
    }

    /// The markers drawn over the view: a ring at each suggested hole, with an arrow for the way it goes (down to drain, up to vent).
    pub(super) fn drain_paint(&self, painter: &egui::Painter, rect: Rect) {
        if !self.printcut.hollow_open || self.drains.marks.is_empty() {
            return;
        }
        let aspect = rect.width() / rect.height().max(1.0);
        let vp = self.cam.projection(aspect) * self.cam.view();
        let project = |w: Vec3| -> Option<Pos2> {
            let c = vp * Vec4::new(w.x, w.y, w.z, 1.0);
            (c.w > 1e-6).then(|| Pos2::new(rect.min.x + (c.x / c.w * 0.5 + 0.5) * rect.width(), rect.min.y + (0.5 - c.y / c.w * 0.5) * rect.height()))
        };
        let radius = self.printcut.drain_mm * 0.5 / self.mm_per_unit();
        for (i, m) in self.drains.marks.iter().enumerate() {
            let w = self.object.transform_point3(m.drain.at);
            let edge = self.object.transform_point3(m.drain.at + m.drain.normal.any_orthonormal_vector() * radius);
            let (Some(c), Some(e)) = (project(w), project(edge)) else { continue };
            let col = if !m.on { Color32::from_gray(150) } else if m.vent { Color32::from_rgb(90, 170, 255) } else { Color32::from_rgb(255, 170, 60) };
            let r = c.distance(e).max(6.0);
            let moving = self.drains.moving == Some(i);
            painter.circle(c, r + 2.0, Color32::from_black_alpha(120), Stroke::new(if moving { 3.5 } else { 2.0 }, col));
            // The way out: down for a drain, up for a vent.
            let out = self.object.transform_vector3(m.drain.normal).normalize_or_zero();
            if let Some(tip) = project(w + out * radius * 6.0) {
                painter.arrow(c, { let d = tip - c; let l = d.length().max(1e-3); d / l * l.clamp(r + 6.0, r + 26.0) }, Stroke::new(2.0, col));
            }
            painter.text(c + egui::vec2(r + 5.0, -r - 3.0), Align2::LEFT_BOTTOM, format!("{} {}", if m.vent { "Vent" } else { "Drain" }, m.cavity + 1), theme::medium(12.0), col);
        }
    }
}
