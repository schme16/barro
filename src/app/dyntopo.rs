//! Dynamic topology in the window: the switch and its detail in the **Remesh** menu, the pill that
//! says it's on, the question about subdivision levels, and the hook that starts each stroke with it.
//! The work itself is in `topo.rs`.

use egui::{Align2, RichText};

use super::BarroApp;
use crate::brush::{Stroke, Tool};
use crate::history::MeshData;
use crate::theme::pal;
use crate::topo::{self, Settings, Topo};

#[derive(Default)]
pub struct DynTopo {
    pub settings: Settings,
    pub topo: Box<Topo>,
    /// Asking whether to drop the levels before turning it on.
    confirm: bool,
}

impl DynTopo {
    /// `BARRO_DYNTOPO=<detail>` opens with it on at that detail (the bench and the captures use it); `+constant` keeps one edge length instead.
    pub fn from_env() -> DynTopo {
        let mut d = DynTopo::default();
        if let Ok(v) = std::env::var("BARRO_DYNTOPO") {
            d.settings.on = true;
            for part in v.split('+') {
                match part {
                    "constant" => d.settings.constant = true,
                    "keep" => d.settings.collapse = false,
                    "straight" => d.settings.relax = false,
                    n => {
                        if let Ok(n) = n.parse::<f32>() {
                            d.settings.detail = n.clamp(topo::DETAIL.0, topo::DETAIL.1);
                        }
                    }
                }
            }
        }
        d
    }
}

/// "3.2", "0.045": the edge length in model units.
fn edge_text(edge: f32) -> String {
    if edge >= 10.0 { format!("{edge:.1}") } else if edge >= 1.0 { format!("{edge:.2}") } else if edge >= 0.1 { format!("{edge:.3}") } else { format!("{edge:.4}") }
}

impl BarroApp {
    /// Why dynamic topology can't be used now, if it can't.
    fn dyntopo_blocked(&self) -> Option<&'static str> {
        if self.swapping() || self.history.busy() || self.mask_tools.busy() || self.active.is_some() {
            Some("Wait for what's under way to finish")
        } else {
            None
        }
    }

    /// Turns it on (after the question about levels, if there are any) or off.
    pub(super) fn dyntopo_set(&mut self, on: bool) {
        if on && self.painting_ask(super::skinwork::Pending::Dyntopo) {
            return;
        }
        if on && !self.layers_gate(super::layerwork::Ask::Bake("Dynamic topology adds and takes away points as you sculpt")) {
            return;
        }
        if !on {
            self.dyntopo.settings.on = false;
            self.dyntopo.confirm = false;
            return;
        }
        if self.mesh.multi.is_some() {
            self.dyntopo.confirm = true;
        } else {
            self.dyntopo_start();
        }
    }

    /// A painted model can't have its triangles changed under it: the painting goes as a step of its own, so undo brings it back with the clay.
    fn dyntopo_let_go_painting(&mut self) {
        if self.mesh.skin().is_none() {
            return;
        }
        let before = MeshData::of(&self.mesh);
        self.mesh.skin = None;
        let after = MeshData::of(&self.mesh);
        self.history.push_topology(before, after);
        self.history.label("Let go of the painting (for dynamic topology)");
        self.files.changed();
    }

    fn dyntopo_start(&mut self) {
        self.dyntopo.confirm = false;
        self.dyntopo_let_go_painting();
        if self.dyntopo.settings.edge <= 0.0 {
            self.dyntopo.settings.edge = Settings::edge_start(self.mesh.bounds().radius());
        }
        self.dyntopo.settings.on = true;
        self.dyntopo.topo.stale();
        self.dyntopo_ready();
    }

    /// With it on and nothing in the way, gets the mesh ready for a stroke now (the last pages filled out, room for new ones, the free
    /// slots found), so the first dab of the first stroke costs what a later one does.
    fn dyntopo_ready(&mut self) {
        let s = &self.dyntopo;
        if !s.settings.on || s.topo.is_fresh() || self.active.is_some() || self.mesh_new || self.swapping() || self.history.busy() || self.mesh.multi.is_some() || self.renderer.as_ref().is_some_and(|r| r.indexing()) {
            return;
        }
        let was = self.mesh.slack;
        self.dyntopo.topo.prepare(&mut self.mesh);
        self.dirty.grow(self.mesh.pos.len());
        // With part of the model hidden the card's list of triangles was packed to the shown ones; it's sent again slot for slot, so a stroke can send just the slots it wrote.
        if !was && self.mesh.hide.any() {
            self.dirty.hide_changed = true;
        }
    }

    /// The levels go, as one step undo can bring back (the way a remesh drops them), and dynamic topology goes on.
    fn dyntopo_drop_levels(&mut self) {
        let before = MeshData::of(&self.mesh);
        self.mesh.multi = None;
        let after = MeshData::of(&self.mesh);
        self.history.push_topology(before, after);
        self.history.label("Delete the levels (for dynamic topology)");
        self.files.changed();
        self.dyntopo_start();
    }

    /// Starts a stroke with dynamic topology when it's on and the brush works the surface.
    pub(super) fn dyntopo_begin(&mut self, stroke: &mut Stroke, tool: Tool) {
        if !self.dyntopo.settings.on || matches!(tool, Tool::Mask | Tool::Grab | Tool::ElasticGrab | Tool::FaceSet) || self.mesh.multi.is_some() {
            return;
        }
        self.dyntopo_let_go_painting();
        let topo = std::mem::take(&mut self.dyntopo.topo);
        stroke.dyntopo(self.dyntopo.settings, topo, &mut self.mesh);
    }

    /// The section of the **Remesh** menu: the switch, and how fine the detail it adds is.
    pub(super) fn dyntopo_menu(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        let blocked = self.dyntopo_blocked();
        let mut on = self.dyntopo.settings.on;
        let check = ui.add_enabled(blocked.is_none() || on, egui::Checkbox::new(&mut on, "Dynamic topology"));
        let check = match blocked {
            Some(why) if !on => check.on_disabled_hover_text(why),
            _ => check.on_hover_text("Adds triangles under the brush where you need them, and takes away ones that are smaller than they need to be. The mask and the rest of the model stay as they are"),
        };
        if check.changed() {
            self.dyntopo_set(on);
        }
        let s = &mut self.dyntopo.settings;
        ui.add_enabled_ui(s.on, |ui| {
            let reach = self.mesh.bounds().radius();
            if s.constant {
                let (lo, hi) = Settings::edge_range(reach);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Edge").color(pal().text_2));
                    ui.add(egui::Slider::new(&mut s.edge, lo..=hi).logarithmic(true).show_value(false)).on_hover_text("The edge length to keep, in the model's own units, wherever you work and whatever the zoom");
                    ui.label(RichText::new(edge_text(s.edge)).font(crate::theme::mono(12.0)).color(pal().text));
                });
            } else {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Detail").color(pal().text_2));
                    ui.add(egui::Slider::new(&mut s.detail, topo::DETAIL.0..=topo::DETAIL.1).logarithmic(true).show_value(false)).on_hover_text("How many edges fit across the brush. More is finer, and it follows the brush: a bigger brush leaves bigger triangles");
                    ui.label(RichText::new(format!("{:.0}", s.detail)).font(crate::theme::mono(12.0)).color(pal().text));
                });
            }
            ui.checkbox(&mut s.constant, "Keep one edge length").on_hover_text("Hold the same edge length in the world, for hard surface work, instead of following the brush");
            ui.checkbox(&mut s.relax, "Relax new points").on_hover_text("Put the points a split makes on the curve the edge lies along and even them out along the surface, so detail added on a round form doesn't sit inside it. Off, they sit in the middle of the edge");
            ui.checkbox(&mut s.collapse, "Take away detail too").on_hover_text("Join edges much shorter than the detail, so a big brush evens out fine triangles. Off, it only ever adds");
        });
    }

    /// The pill's words, when it's on.
    pub(super) fn dyntopo_pill(&self) -> Option<String> {
        let s = &self.dyntopo.settings;
        s.on.then(|| if s.constant { format!("Dyntopo {}", edge_text(s.edge)) } else { format!("Dyntopo {:.0}", s.detail) })
    }

    /// Once a frame: a new mesh or a changed one means the free slots are looked for again, and it goes off when the model gets levels it can't work with.
    pub(super) fn dyntopo_frame(&mut self, ctx: &egui::Context) {
        if self.mesh_new {
            self.dyntopo.topo.stale();
        }
        if self.dyntopo.settings.on && self.active.is_none() && self.mesh.multi.is_some() {
            self.dyntopo.settings.on = false;
        }
        self.dyntopo_ready();
        self.dyntopo_ui(ctx);
    }

    /// The question about levels, while it's asked.
    pub(super) fn dyntopo_ui(&mut self, ctx: &egui::Context) {
        if !self.dyntopo.confirm {
            return;
        }
        let levels = self.mesh.multi.as_ref().map_or(0, |m| m.top() + 1);
        let mut answer = None;
        egui::Window::new("Dynamic topology drops the levels").collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.label(format!("This model has {levels} subdivision levels. Adding and taking away triangles under the brush makes them one mesh, so the levels go and what's on screen is all that's left."));
            ui.label(RichText::new("Undo brings them back.").color(pal().text_2));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button("Turn it on").clicked() {
                    answer = Some(true);
                }
                if ui.button("Keep the levels").clicked() {
                    answer = Some(false);
                }
            });
        });
        match answer {
            Some(true) => self.dyntopo_drop_levels(),
            Some(false) => self.dyntopo.confirm = false,
            None => {}
        }
    }
}
