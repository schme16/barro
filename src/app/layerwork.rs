//! The window's side of the sculpt layers (`sculptlayers.rs`, `layerpanel.rs`): what the panel asks for becomes an undo step, strokes on a
//! layer are made the layer's own after each frame's dabs, and a changed strength or an undo moves the points a few pages a frame.
//! A change of topology (a remesh, a decimate, dynamic topology, a pose) can't carry the layers along, so it asks first and offers to bake
//! them into the clay.

use std::time::Duration;

use egui::{Align2, Context, Rect};

use super::{BarroApp, levels};
use crate::brush::Tool;
use crate::layerpanel::{Action, Panel, Phase};
use crate::sculptlayers::{self as sl, Settle, Stack};

/// What waits for a yes to baking the layers, and is done again once they are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ask {
    Remesh,
    Decimate,
    Levels(levels::Op),
    /// Something that needs the tool in hand (dynamic topology, a pose, a cut): the layers are baked and the person tries again.
    Other(&'static str),
}

/// How much of a frame the points following a slider may take, and how many pages at the most (a page is 20 KB to the card).
const SLICE: Duration = Duration::from_micros(2500);
const PAGES_A_FRAME: usize = 40;
/// How many pages of a layer's offsets go to the card in a frame while a drag is being made ready.
const OFFSET_PAGES: usize = 48;

/// A layer's strength being dragged on the card: the offsets (in the object's own space) go over a few pages a frame, then the card adds
/// `strength - s_buf` of them to every point as it draws, and when the drag is let go the points go into the mesh in order while the card
/// carries on adding to the rest.
pub struct GpuDrag {
    layer: usize,
    /// What the layer added when the offsets were made (what the points in the mesh have).
    s_buf: f32,
    pages: Vec<u32>,
    /// The longest offset the layer has, which the card's packed offsets are measured against.
    longest: f32,
    built: usize,
    begun: bool,
    committing: bool,
}

#[derive(Default)]
pub struct LayerWork {
    pub gpu: Option<GpuDrag>,
    pub panel: Panel,
    /// The points following a changed number, a few pages a frame.
    pub settle: Option<Settle>,
    /// A slider being dragged: the layers as they were when it began, and the pages the layer reaches.
    drag: Option<(Stack, Vec<u32>)>,
    pub ask: Option<Ask>,
    /// For the bench: the frames a settle took and what they cost.
    pub frame_ms: Vec<f32>,
}

impl LayerWork {
    pub fn busy(&self) -> bool {
        self.settle.as_ref().is_some_and(|s| !s.done()) || self.gpu.as_ref().is_some_and(|g| g.committing)
    }

    /// What the card is to add while a strength is dragged: how much of the offsets, and how many points from the first are already in the mesh.
    pub fn card(&self, mesh: &crate::mesh::SculptMesh) -> Option<(f32, f32, u32)> {
        let g = self.gpu.as_ref().filter(|g| g.begun && g.built == g.pages.len())?;
        let eff = sl::stack(mesh)?.list.get(g.layer)?.eff();
        let done = if g.committing { self.settle.as_ref().map_or(u32::MAX, |s| s.through()) } else { 0 };
        Some((eff - g.s_buf, g.longest, done))
    }

    /// Every frame, with the card in hand: sends the dragged layer's offsets over a few pages at a time, and lets them go when the drag is over.
    pub fn gpu_step(&mut self, mesh: &crate::mesh::SculptMesh, r: &mut crate::renderer::Renderer, device: &eframe::egui_wgpu::wgpu::Device, queue: &eframe::egui_wgpu::wgpu::Queue) -> usize {
        let Some(g) = self.gpu.as_mut() else {
            r.layer_end(device);
            return 0;
        };
        if !g.begun {
            r.layer_begin(device, mesh.pos.len());
            g.begun = true;
        }
        let mut sent = 0;
        if g.built < g.pages.len() {
            let end = (g.built + OFFSET_PAGES).min(g.pages.len());
            let batch = &g.pages[g.built..end];
            for (&p, w) in batch.iter().zip(sl::world_offsets(mesh, g.layer, batch, g.longest)) {
                sent += r.layer_write(queue, p as usize * crate::mesh::PAGE, &w);
            }
            g.built = end;
        }
        sent
    }
}

impl BarroApp {
    /// What the panel says is in the way, if anything.
    fn layers_why_not(&self) -> Option<&'static str> {
        if self.active.is_some() {
            Some("Finish the stroke first")
        } else if self.history.busy() || self.swapping() {
            Some("Wait for the model to finish rebuilding")
        } else if self.layers.busy() && self.layers.drag.is_none() {
            Some("The layers are still settling")
        } else {
            None
        }
    }

    /// Brushes that move the clay work on a layer; the mask and face sets don't.
    fn tool_moves_clay(tool: Tool) -> bool {
        !matches!(tool, Tool::Mask | Tool::FaceSet | Tool::Cut | Tool::Tube | Tool::Lathe)
    }

    /// Whether a stroke of `tool` may begin: not while the points follow a number, and not on a layer that is turned off (it would
    /// put detail where nothing shows it).
    pub(super) fn layers_allow_stroke(&mut self, tool: Tool) -> bool {
        if !sl::has(&self.mesh) || !Self::tool_moves_clay(tool) {
            return true;
        }
        if self.layers.busy() {
            return false;
        }
        let st = sl::stack(&self.mesh).unwrap();
        if let Some(l) = st.active.and_then(|a| st.list.get(a)).filter(|l| l.eff() <= 0.0) {
            let why = if l.visible { format!("{} is at 0%, so a stroke on it would not show. Turn it up, or pick the Base", l.name) } else { format!("{} is turned off, so a stroke on it would not show. Turn it on, or pick the Base", l.name) };
            self.files.say(why);
            return false;
        }
        true
    }

    /// Makes what this frame's dabs moved the layers' own. Done after the dabs and before the normals and the card.
    pub(super) fn layers_sync_stroke(&mut self) {
        if !sl::has(&self.mesh) || self.dirty.moved.is_empty() {
            return;
        }
        let Some(a) = self.active.as_mut() else { return };
        if !Self::tool_moves_clay(a.stroke.tool) {
            return;
        }
        let moved = self.dirty.moved.clone();
        sl::sync(&mut self.mesh, &moved, sl::Mode::Active, Some(&mut a.stroke.before), &mut self.dirty);
    }

    /// Every frame: an undo that changed the layers starts the points following, and the points that are following take their slice.
    pub(super) fn layers_tick(&mut self, ctx: &Context) {
        if std::mem::take(&mut self.dirty.layer_edit) {
            let pages = sl::reach_all(&self.mesh);
            match &mut self.layers.settle {
                Some(s) => s.widen(&pages),
                None => self.layers.settle = Some(Settle::new(pages)),
            }
        }
        let Some(s) = self.layers.settle.as_mut() else { return };
        if !s.done() {
            let t = std::time::Instant::now();
            s.step(&mut self.mesh, &mut self.dirty, SLICE, PAGES_A_FRAME);
            self.layers.frame_ms.push(t.elapsed().as_secs_f32() * 1000.0);
            ctx.request_repaint();
        }
        if s.done() && self.layers.drag.is_none() {
            self.layers.settle = None;
            if self.layers.gpu.as_ref().is_some_and(|g| g.committing) {
                self.layers.gpu = None;
            }
            self.files.changed();
        }
    }

    fn layers_push(&mut self, edit: Option<sl::Edit>, name: &str) {
        if let Some(e) = edit {
            self.history.push_layers(e, name);
            self.files.changed();
        }
    }

    /// Starts the points following a changed number over these pages.
    pub(super) fn layers_follow(&mut self, pages: Vec<u32>) {
        match &mut self.layers.settle {
            Some(s) => s.widen(&pages),
            None => self.layers.settle = Some(Settle::new(pages)),
        }
    }

    /// The panel, over the view above the Objects panel, and what it asked for.
    pub(super) fn layers_panel(&mut self, ctx: &Context, vp: Rect) {
        let why = self.layers_why_not().map(|w| if self.layers.drag.is_some() { "" } else { w }).filter(|w| !w.is_empty());
        let lift = 30.0 + self.objpanel.height + 10.0;
        let actions = self.layers.panel.show(ctx, vp, lift, sl::stack(&self.mesh), why);
        for a in actions {
            self.layers_action(a);
        }
        self.layers_ask_ui(ctx);
    }

    pub(super) fn layers_action(&mut self, a: Action) {
        let Some(now) = sl::stack(&self.mesh).cloned().or_else(|| matches!(a, Action::Add).then(Stack::default)) else { return };
        match a {
            Action::Select(sel) => {
                let mut s = now;
                s.active = sel;
                self.mesh.layers.stack = Some(s);
            }
            Action::Add => {
                let edit = sl::add_layer(&mut self.mesh);
                self.layers.panel.folded = false;
                if edit.is_none() {
                    self.files.say("A model holds up to 16 layers");
                }
                self.layers_push(edit, "Add layer");
            }
            Action::Visible(i) => {
                let mut s = now;
                s.list[i].visible = !s.list[i].visible;
                let pages = sl::reach(&self.mesh, i);
                let edit = sl::set_stack(&mut self.mesh, s);
                self.layers_push(edit, "Show or hide layer");
                self.layers_follow(pages);
            }
            Action::Strength(i, v, phase) => {
                if i >= now.list.len() {
                    return;
                }
                if phase == Phase::Start && self.layers.drag.is_none() {
                    if self.layers.busy() {
                        return;
                    }
                    let pages = sl::reach(&self.mesh, i);
                    // With the card in hand the strength is drawn there while it is dragged; without, the points follow a few pages a frame.
                    if self.renderer.is_some() && !pages.is_empty() {
                        self.layers.gpu = Some(GpuDrag { layer: i, s_buf: now.list[i].eff(), pages: pages.clone(), longest: sl::longest(&self.mesh, i), built: 0, begun: false, committing: false });
                    }
                    self.layers.drag = Some((now.clone(), pages));
                }
                let mut s = now;
                if phase != Phase::End {
                    s.list[i].strength = v.clamp(0.0, sl::MAX_STRENGTH);
                    self.mesh.layers.stack = Some(s);
                    if self.layers.gpu.is_none()
                        && let Some((_, pages)) = &self.layers.drag
                    {
                        let pages = pages.clone();
                        self.layers_follow(pages);
                    }
                } else if let Some((before, pages)) = self.layers.drag.take() {
                    // One step for the whole drag: the layers as they were, then as they are.
                    let after = s;
                    self.mesh.layers.stack = Some(before);
                    let edit = sl::set_stack(&mut self.mesh, after);
                    self.layers_push(edit, "Layer strength");
                    match self.layers.gpu.as_mut() {
                        // The offsets are all on the card: the points go into the mesh in order, and the card adds to the rest meanwhile.
                        Some(g) if g.begun && g.built == g.pages.len() => {
                            g.committing = true;
                            self.layers.settle = Some(Settle::new(pages));
                        }
                        Some(_) => {
                            self.layers.gpu = None;
                            self.layers_follow(pages);
                        }
                        None => {}
                    }
                }
            }
            Action::Rename(i, name) => {
                let mut s = now;
                if !name.is_empty() && s.list[i].name != name {
                    s.list[i].name = name;
                    let edit = sl::set_stack(&mut self.mesh, s);
                    self.layers_push(edit, "Rename layer");
                }
            }
            Action::Delete(i) => {
                let pages = sl::reach(&self.mesh, i);
                let edit = sl::delete_layer(&mut self.mesh, i);
                self.layers_push(edit, "Delete layer");
                self.layers_follow(pages);
            }
            Action::MergeDown(i) => {
                let edit = sl::merge_down(&mut self.mesh, i);
                self.layers_push(edit, "Merge layer down");
            }
            Action::Move(i, up) => {
                let edit = sl::move_layer(&mut self.mesh, i, up);
                self.layers_push(edit, "Move layer");
            }
            Action::Bake => {
                let edit = sl::bake(&mut self.mesh);
                self.layers_push(edit, "Bake layers");
            }
        }
    }

    /// Before something that can't carry the layers along: with none, it may go on; with some, a question is put and it may not yet.
    /// `Ask::Other` is for what the person starts again by hand once the layers are baked.
    pub(super) fn layers_gate(&mut self, ask: Ask) -> bool {
        if !sl::has(&self.mesh) {
            return true;
        }
        if self.layers.busy() {
            self.files.say("The layers are still settling; try again in a moment");
            return false;
        }
        self.layers.ask = Some(ask);
        false
    }

    fn layers_ask_ui(&mut self, ctx: &Context) {
        let Some(ask) = self.layers.ask else { return };
        let what = match ask {
            Ask::Remesh => "A remesh builds the model again with new points",
            Ask::Decimate => "Decimating builds the model again with fewer points",
            Ask::Levels(_) => "Changing the subdivision levels builds the model again",
            Ask::Other(w) => w,
        };
        let mut done = None;
        egui::Window::new("Layers can't go through this").anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO).collapsible(false).resizable(false).show(ctx, |ui| {
            ui.set_max_width(340.0);
            ui.label(format!("{what}, and the sculpt layers are made for the points they were sculpted on. Bake them into the clay first and everything looks just as it does now, but the layers are gone (undo brings them back)."));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button("Bake the layers and go on").clicked() {
                    done = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    done = Some(false);
                }
            });
        });
        let Some(go) = done else { return };
        self.layers.ask = None;
        if !go {
            return;
        }
        self.layers.settle = None;
        let edit = sl::bake(&mut self.mesh);
        self.layers_push(edit, "Bake layers");
        match ask {
            Ask::Remesh => {
                self.remesh_start(ctx);
            }
            Ask::Decimate => {
                self.decimate_start(ctx);
            }
            Ask::Levels(op) => {
                self.levels_start(ctx, op);
            }
            Ask::Other(_) => self.files.say("Layers baked. Go on."),
        }
    }
}
