//! The window's side of face sets (`faceset.rs`): the **Face sets** part of the Masking menu, the menu a right click on a
//! patch opens, the Face set brush's current set, and splitting a set off on a worker.
//!
//! Every operation but the split works on the whole list of triangles in parallel and takes a few milliseconds even at
//! 5 million, so it runs on the spot and is one undo step. The split builds two new meshes (the border points are in both): what's
//! left takes the object's place, like a remesh, and the piece becomes an object of its own next to it (`app/scene.rs`).

use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use egui::{Color32, Context, RichText};
use glam::Vec3;

use super::BarroApp;
use super::levels::{pool, short_count};
use crate::brush::Step;
use crate::faceset::{self, colour_of};
use crate::history::MeshData;
use crate::io::Progress;
use crate::io::snapshot::PageCache;
use crate::mesh::SculptMesh;
use crate::theme::pal;

/// What a finished split brings back.
struct Done {
    /// What's left of the model, and the piece cut off it (an object of its own).
    mesh: SculptMesh,
    pos_cache: PageCache<Vec3>,
    before: MeshData,
    after: MeshData,
    piece: SculptMesh,
    piece_cache: PageCache<Vec3>,
}

struct SplitJob {
    progress: Progress,
    rx: Receiver<Result<Done, String>>,
}

/// What can be done to a set.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    Hide,
    Isolate,
    Mask,
    MaskRest,
    Grow,
    Shrink,
    Split,
    /// Ease the line of its border, or cut a groove along it (a panel with sliders and a live preview, `app/border.rs`).
    PolishBorder,
    CreaseBorder,
    /// A new set out of what's masked, or out of what's hidden.
    FromMask,
    FromHidden,
    /// Every triangle out of its set.
    ClearAll,
}

#[derive(Default)]
pub struct Sets {
    /// The set the brush paints and the menu's operations work on.
    pub current: u16,
    /// Whether the sets are tinted on the model (the brush shows them whatever this says).
    pub off: bool,
    /// How many triangles each set has, worked out when the menu is open and the model has changed.
    list: Vec<(u16, usize)>,
    list_at: Option<u64>,
    /// The right-click menu is open for this set.
    pub target: Option<u16>,
    job: Option<SplitJob>,
    /// The border panel and its preview.
    pub border: super::border::Tool,
    /// Asking whether to drop the levels before splitting this set.
    confirm: Option<u16>,
}

impl Sets {
    pub fn busy(&self) -> bool {
        self.job.is_some() || self.border.open
    }

    /// Drops what's under way (a new or opened model).
    pub fn reset(&mut self) {
        self.job = None;
        self.border.reset();
        self.confirm = None;
        self.list_at = None;
        self.target = None;
        self.current = 0;
    }
}

pub fn swatch(ui: &mut egui::Ui, id: u16, size: f32) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::click());
    let [red, green, blue] = colour_of(id);
    let fill = if id == 0 { pal().text_3.gamma_multiply(0.5) } else { Color32::from_rgb(red, green, blue) };
    ui.painter().rect_filled(rect, 4.0, fill);
    ui.painter().rect_stroke(rect, 4.0, egui::Stroke::new(1.0, pal().panel_line), egui::StrokeKind::Inside);
    r
}

fn name_of(id: u16) -> String {
    if id == 0 { "Plain clay".into() } else { format!("Set {id}") }
}

impl BarroApp {
    /// What stops an operation on the sets: something else is working on the model.
    fn sets_free(&self) -> bool {
        !(self.swapping() || self.history.busy() || self.mask_tools.busy() || self.active.is_some() || self.sets.busy() || self.objs.why_not().is_some())
    }

    /// The set under the pointer, when it's over the model.
    pub(super) fn set_under(&self, rect: egui::Rect, p: egui::Pos2) -> Option<u16> {
        let (o, d) = self.ray(rect, p);
        self.mesh.raycast(o, d).map(|(_, t)| self.mesh.sets.id(t as usize))
    }

    /// The first number nobody uses.
    pub(super) fn next_set(&self) -> u16 {
        self.mesh.sets.highest().saturating_add(1).max(1)
    }

    /// Whether the tint is on: the brush shows it whatever the View menu says.
    pub(super) fn tint_sets(&self) -> bool {
        !self.sets.off || self.tool == crate::brush::Tool::FaceSet
    }

    /// New numbers for the triangles, as one undo step.
    fn sets_install(&mut self, ids: Vec<u16>) {
        let (change, moved) = self.mesh.set_face_sets(ids);
        for v in moved {
            self.dirty.note_set(v);
        }
        if !change.is_empty() {
            self.history.push_sets(change);
            self.files.changed();
        }
    }

    /// Does `op` to the current set.
    pub(super) fn sets_do(&mut self, ctx: &Context, op: Op) {
        if !self.sets_free() {
            return;
        }
        let set = self.sets.current;
        let (n, nv) = (self.mesh.tris.len(), self.mesh.pos.len());
        match op {
            Op::Hide | Op::Isolate => {
                let bits = faceset::hide_bits(self.mesh.sets.ids(), n, self.mesh.hide.bits(), set, op == Op::Isolate);
                let change = self.mesh.set_hidden(bits);
                self.dirty.note_hide();
                if !change.is_empty() {
                    self.history.push_hide(change);
                    self.files.changed();
                }
            }
            Op::Mask | Op::MaskRest => {
                let new = faceset::mask_by_set(self.mesh.sets.ids(), &self.mesh.adj, self.mesh.mask.values(), nv, set, op == Op::MaskRest);
                let (verts, old) = crate::maskops::diff(self.mesh.mask.values(), &new);
                if !verts.is_empty() {
                    self.mesh.mask.install(new);
                    for &v in &verts {
                        self.dirty.note_mask(v);
                    }
                    self.keep_step(Step { verts, mask: old, ..Step::default() });
                }
            }
            Op::Grow => {
                let ids = faceset::grow(self.mesh.sets.ids(), &self.mesh.tris, &self.mesh.adj, self.mesh.hide.bits(), nv, set);
                self.sets_install(ids);
            }
            Op::Shrink => {
                let ids = faceset::shrink(self.mesh.sets.ids(), &self.mesh.tris, &self.mesh.adj, nv, set);
                self.sets_install(ids);
            }
            Op::FromMask => {
                if self.mesh.mask.is_empty() {
                    return;
                }
                let new = self.next_set();
                let ids = faceset::from_mask(self.mesh.sets.ids(), &self.mesh.tris, self.mesh.mask.values(), new);
                self.sets_install(ids);
                self.sets.current = new;
            }
            Op::FromHidden => {
                if !self.mesh.hide.any() {
                    return;
                }
                let new = self.next_set();
                let ids = faceset::from_hidden(self.mesh.sets.ids(), n, self.mesh.hide.bits(), new);
                self.sets_install(ids);
                self.sets.current = new;
            }
            Op::ClearAll => self.sets_install(Vec::new()),
            Op::PolishBorder => self.border_open(crate::setborder::Mode::Polish),
            Op::CreaseBorder => self.border_open(crate::setborder::Mode::Crease),
            Op::Split => {
                if self.mesh.multi.is_some() {
                    self.sets.confirm = Some(set);
                } else {
                    self.split_start(ctx, set);
                }
            }
        }
    }

    /// A recipe's `face_sets` step on the object in hand: Clear all is the menu's own, and a merge moves the triangles of some sets into another as one undo
    /// step, as the menu's operations install their numbers. Says what it did, or why it couldn't.
    pub(super) fn sets_recipe(&mut self, ctx: &Context, what: &crate::recipe::SetsDo) -> Result<String, String> {
        if let Some(why) = self.objs.why_not() {
            return Err(why.to_string());
        }
        if !self.sets_free() {
            return Err("something else is still working on the model".to_string());
        }
        let list = faceset::tally(self.mesh.sets.ids());
        match what {
            crate::recipe::SetsDo::Clear => {
                if list.is_empty() {
                    return Ok("no triangle was in a set".to_string());
                }
                let n: usize = list.iter().map(|(_, c)| c).sum();
                self.sets_do(ctx, Op::ClearAll);
                Ok(format!("{n} triangles out of {} sets", list.len()))
            }
            crate::recipe::SetsDo::Merge { sets, into } => {
                let moved: usize = list.iter().filter(|(s, _)| sets.contains(s)).map(|(_, c)| c).sum();
                if moved == 0 {
                    let has = list.iter().map(|(s, _)| s.to_string()).collect::<Vec<_>>().join(", ");
                    return Err(format!("none of the sets {} has a triangle in it (the object's sets are {})", sets.iter().map(u16::to_string).collect::<Vec<_>>().join(", "), if has.is_empty() { "none".to_string() } else { has }));
                }
                let ids = faceset::merge(self.mesh.sets.ids(), sets, *into);
                self.sets_install(ids);
                if *into != 0 {
                    self.sets.current = *into;
                }
                Ok(format!("{moved} triangles of sets {} into {}", sets.iter().map(u16::to_string).collect::<Vec<_>>().join(", "), if *into == 0 { "plain clay".to_string() } else { format!("set {into}") }))
            }
        }
    }

    /// Whether an operation can do anything now, and if not why not.
    fn sets_can(&self, op: Op) -> Result<(), &'static str> {
        if let Some(why) = self.objs.why_not() {
            return Err(why);
        }
        if !self.sets_free() {
            return Err("Wait for what's under way to finish");
        }
        let set = self.sets.current;
        let has = |s: u16| self.sets.list.iter().any(|&(i, _)| i == s) || (s == 0 && self.mesh.sets.count() < self.mesh.tris.len());
        match op {
            Op::FromMask if self.mesh.mask.is_empty() => Err("Nothing is masked"),
            Op::FromHidden if !self.mesh.hide.any() => Err("Nothing is hidden"),
            Op::ClearAll if !self.mesh.sets.any() => Err("No triangle is in a set"),
            Op::FromMask | Op::FromHidden | Op::ClearAll => Ok(()),
            _ if !self.mesh.sets.any() => Err("Paint a set first (the Face set brush, G)"),
            _ if !has(set) => Err("That set has nothing in it yet"),
            _ => Ok(()),
        }
    }

    /// The numbers' tally (call it before `sets_can`, which reads it), worked out again when the model changed since it was last.
    fn sets_list(&mut self) -> &[(u16, usize)] {
        if self.sets.list_at != Some(self.mesh.sets.version()) {
            self.sets.list = faceset::tally(self.mesh.sets.ids());
            self.sets.list_at = Some(self.mesh.sets.version());
        }
        &self.sets.list
    }

    /// The set's part of the Masking menu.
    pub(super) fn sets_menu(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.separator();
        ui.label(RichText::new("Face sets").color(pal().text_2));
        ui.label(RichText::new("Paint parts of the model with the Face set brush (G), then hide, isolate, mask or split a part off as an object of its own. Right click a patch to pick its set.").size(11.5).color(pal().text_3));
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            swatch(ui, self.sets.current, 18.0);
            ui.label(RichText::new(name_of(self.sets.current)).color(pal().text));
            if ui.button("New set").on_hover_text("Pick a number nothing uses yet, to paint with").clicked() {
                self.sets.current = self.next_set();
            }
        });
        let list: Vec<(u16, usize)> = self.sets_list().to_vec();
        if !list.is_empty() {
            let total = self.mesh.tris.len().max(1) as f32;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for &(id, count) in list.iter().take(24) {
                    let tip = format!("{}: {} triangles, {:.0}% of the model. Click to paint with it", name_of(id), short_count(count), count as f32 / total * 100.0);
                    let picked = id == self.sets.current;
                    let r = swatch(ui, id, if picked { 22.0 } else { 18.0 }).on_hover_text(tip);
                    if r.clicked() {
                        self.sets.current = id;
                    }
                }
            });
            if list.len() > 24 {
                ui.label(RichText::new(format!("and {} more", list.len() - 24)).size(11.5).color(pal().text_3));
            }
        }
        ui.add_space(6.0);
        let mut asked = None;
        ui.label("Work on this set");
        ui.horizontal_wrapped(|ui| {
            for (op, name, tip) in [
                (Op::Hide, "Hide", "Hide it, and keep what else is hidden"),
                (Op::Isolate, "Isolate", "Hide everything but it (Alt+H shows all again)"),
                (Op::Mask, "Mask", "Mask it and its border, so the brushes leave it alone"),
                (Op::MaskRest, "Mask the rest", "Mask everything that doesn't touch it, to work on this part alone"),
                (Op::Grow, "Grow", "Spread it a ring of triangles, into what isn't hidden"),
                (Op::Shrink, "Shrink", "Take a ring of triangles off its edge, out of any set"),
                (Op::PolishBorder, "Polish border...", "Ease the zigzag of its border into a smooth line along the surface, with sliders and a live preview"),
                (Op::CreaseBorder, "Crease border...", "Cut a groove along its border, with sliders for the width and depth and a live preview"),
                (Op::Split, "Split off as object", "Cut it loose from the rest as an object of its own, in the Objects panel (the points along its border are doubled, so the two no longer touch). Undo puts the shape back; the new object is deleted from the panel"),
            ] {
                let can = self.sets_can(op);
                let button = ui.add_enabled(can.is_ok(), egui::Button::new(name));
                let button = match can {
                    Ok(()) => button.on_hover_text(tip),
                    Err(why) => button.on_disabled_hover_text(why),
                };
                if button.clicked() {
                    asked = Some(op);
                }
            }
        });
        ui.add_space(6.0);
        ui.label("Make a set from");
        ui.horizontal_wrapped(|ui| {
            for (op, name, tip) in [
                (Op::FromMask, "Mask", "A new set of the triangles that are masked"),
                (Op::FromHidden, "Hidden", "A new set of the triangles that are hidden"),
                (Op::ClearAll, "Clear all sets", "Take every triangle out of its set"),
            ] {
                let can = self.sets_can(op);
                let button = ui.add_enabled(can.is_ok(), egui::Button::new(name));
                let button = match can {
                    Ok(()) => button.on_hover_text(tip),
                    Err(why) => button.on_disabled_hover_text(why),
                };
                if button.clicked() {
                    asked = Some(op);
                }
            }
        });
        if let Some(j) = &self.sets.job {
            ui.add_space(6.0);
            ui.add(egui::ProgressBar::new(j.progress.get()).text("Splitting...").desired_width(230.0));
        }
        if let Some(op) = asked {
            self.sets_do(&ctx, op);
            if op != Op::Split {
                ui.close();
            }
        }
    }

    /// What a right click on the model opens: the patch's own set and what to do with it.
    pub(super) fn sets_context(&mut self, ui: &mut egui::Ui) {
        let Some(target) = self.sets.target else {
            ui.close();
            return;
        };
        let ctx = ui.ctx().clone();
        let count = if target == 0 { self.mesh.tris.len() - self.mesh.sets.count() } else { self.sets_list().iter().find(|s| s.0 == target).map_or(0, |s| s.1) };
        ui.horizontal(|ui| {
            swatch(ui, target, 18.0);
            ui.label(RichText::new(format!("{} \u{b7} {} triangles", name_of(target), short_count(count))).color(pal().text));
        });
        ui.separator();
        let mut asked = None;
        if ui.button("Paint with it").on_hover_text("Pick the Face set brush with this set").clicked() {
            self.tool = crate::brush::Tool::FaceSet;
            ui.close();
        }
        for (op, name) in [(Op::Hide, "Hide it"), (Op::Isolate, "Isolate it"), (Op::Mask, "Mask it"), (Op::MaskRest, "Mask the rest"), (Op::Grow, "Grow it"), (Op::Shrink, "Shrink it"), (Op::PolishBorder, "Polish its border..."), (Op::CreaseBorder, "Crease its border..."), (Op::Split, "Split it off as an object")] {
            let can = self.sets_can(op);
            let button = ui.add_enabled(can.is_ok(), egui::Button::new(name));
            let button = match can {
                Ok(()) => button,
                Err(why) => button.on_disabled_hover_text(why),
            };
            if button.clicked() {
                asked = Some(op);
            }
        }
        if let Some(op) = asked {
            self.sets_do(&ctx, op);
            if op != Op::Split {
                ui.close();
            }
        }
    }

    /// Starts cutting a set off on a worker.
    pub(super) fn split_start(&mut self, ctx: &Context, set: u16) {
        self.sets.confirm = None;
        if !self.sets_free() || !self.layers_gate(super::layerwork::Ask::Carry) || self.painting_ask(super::skinwork::Pending::Split(set)) {
            return;
        }
        let snap = self.snapshot_active();
        let multi = self.mesh.multi.clone();
        let keep = self.painting_kept();
        let progress = Progress::default();
        let (p, ctx2) = (progress.clone(), ctx.clone());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pool().install(|| {
                    let scene = snap.into_scene();
                    let mask: Vec<f32> = scene.layers.iter().find(|l| l.name == crate::mask::LAYER).map(|l| l.values.clone()).unwrap_or_default();
                    let before = MeshData { pos: scene.pos.clone(), tris: scene.tris.clone(), mask: mask.clone(), colour: scene.colour.clone(), hidden: scene.hidden.clone(), sets: scene.sets.clone(), multi, layers: None, skin: None };
                    p.set(0.1);
                    let Some((rest, cut)) = faceset::separate(&scene.pos, &scene.tris, &scene.sets, set) else {
                        return Err("it's all of the model, or none of it, so there's nothing to cut it from".to_string());
                    };
                    p.set(0.5);
                    // What's left keeps its own sets and hidden triangles; the piece starts plain, with its hidden ones and its mask.
                    let mut mesh = MeshData { pos: rest.pos.clone(), tris: Arc::new(rest.tris.clone()), mask: rest.points(&mask), colour: Arc::new(rest.points(&scene.colour)), hidden: Arc::new(rest.bits(&scene.hidden)), sets: Arc::new(rest.numbers(&scene.sets)), multi: None, layers: None, skin: None }.into_mesh();
                    let mut piece = MeshData { pos: cut.pos.clone(), tris: Arc::new(cut.tris.clone()), mask: cut.points(&mask), colour: Arc::new(cut.points(&scene.colour)), hidden: Arc::new(cut.bits(&scene.hidden)), sets: Default::default(), multi: None, layers: None, skin: None }.into_mesh();
                    // A painted model's parts keep the painting they had: the triangles are the old ones, so each carries its UVs (`skincarry.rs`).
                    if let Some(old) = &keep {
                        let mut baker = None;
                        let cancel = std::sync::atomic::AtomicBool::new(false);
                        let say = |f: f32| p.set(0.5 + f * 0.45);
                        let ctl = crate::remesh::Ctl { say: &say, cancel: &cancel };
                        for (part, split) in [(&mut mesh, &rest), (&mut piece, &cut)] {
                            crate::skincarry::keep_part(old, &scene.pos, &scene.tris, &split.tri_from, part, &mut baker, &ctl).map_err(|e| format!("the painting couldn't be kept: {e:?}"))?;
                        }
                    }
                    let after = MeshData::of(&mesh);
                    let pos_cache = PageCache::build(&mesh.pos);
                    let piece_cache = PageCache::build(&piece.pos);
                    p.set(1.0);
                    Ok(Done { mesh, pos_cache, before, after, piece, piece_cache })
                })
            }));
            let done = done.unwrap_or_else(|_| Err("something went wrong inside Barro while doing this".to_string()));
            let _ = tx.send(done);
            ctx2.request_repaint();
        });
        self.sets.job = Some(SplitJob { progress, rx });
    }

    /// Once a frame: takes a finished split and swaps it in, and asks about the levels when it must.
    pub(super) fn sets_frame(&mut self, ctx: &Context) {
        if let Some(job) = &self.sets.job {
            match job.rx.try_recv() {
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
                Err(TryRecvError::Disconnected) => self.sets.job = None,
                Ok(result) => {
                    self.sets.job = None;
                    match result {
                        Err(why) => self.files.problem = Some(format!("Couldn't split this set off: {why}.\n\nIt's as it was.")),
                        Ok(Done { mesh, pos_cache, before, after, piece, piece_cache }) => {
                            let t = Instant::now();
                            let name = format!("{} part", self.objs.current().name);
                            let parent = self.objs.current().id;
                            self.adopt_mesh(mesh, pos_cache, before, after);
                            self.history.label("Split off a set");
                            // The new object is part of that step: undo takes it away and redo brings it back (`splitlink.rs`).
                            let step = self.history.newest();
                            let piece = self.add_piece(&name, piece, piece_cache);
                            if let Some(step) = step {
                                self.splits.add(parent, step, piece);
                            }
                            log::info!("swapped the split model in {:.1} ms", t.elapsed().as_secs_f32() * 1000.0);
                        }
                    }
                }
            }
        }
        if let Some(set) = self.sets.confirm {
            let levels = self.mesh.multi.as_ref().map_or(0, |m| m.top() + 1);
            let mut answer = None;
            crate::modal::Modal::new("Splitting drops the levels").show(ctx, |ui| {
                ui.label(format!("This model has {levels} subdivision levels. A split makes a new mesh, so the levels go and what's on screen is all that's left."));
                ui.label(RichText::new("Undo brings them back.").color(pal().text_2));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Split").clicked() {
                        answer = Some(true);
                    }
                    if ui.button("Keep the levels").clicked() {
                        answer = Some(false);
                    }
                });
            });
            match answer {
                Some(true) => self.split_start(ctx, set),
                Some(false) => self.sets.confirm = None,
                None => {}
            }
        }
    }
}
