//! The window's side of printing: the unit the scene is in, the size of the model shown in the view, the scale figures beside it, **Set size**
//! (type a height and the object scales to it), and the dialog that asks how to write an STL, 3MF or OBJ for a printer.
//!
//! The unit says what a 1 in the model means (millimetres unless you change it, `units.rs`), and it is saved with the project. The readout
//! at the bottom of the view is the box round everything that shows, worked out from the page bounds the mesh already keeps, so it follows a
//! brush stroke for next to nothing. The figures (`figures.rs`) are meshes the card holds under ids no object has, drawn as ghosts through
//! the same pass as the objects, and placed beside the model by a matrix each frame, so a change of unit or size costs no upload.

use crate::theme::Menus as _;
use egui::{Context, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use glam::Vec3;

use super::{BarroApp, scene};
use crate::figures::{self, Figure};
use crate::io::print::{self, Kind};
use crate::io::Format;
use crate::mesh::SculptMesh;
use crate::renderer::Draw;
use crate::theme::{self, pal};
use crate::units::{self, Side, Unit};

/// Where **Set size** holds still while the object grows or shrinks.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Hold {
    /// The middle of the underside of the object's box: a figure keeps its feet on the floor.
    #[default]
    Feet,
    Middle,
    /// The object's own origin.
    Origin,
    /// The scene's origin.
    Scene,
}

impl Hold {
    const ALL: [Hold; 4] = [Hold::Feet, Hold::Middle, Hold::Origin, Hold::Scene];

    fn name(self) -> &'static str {
        match self {
            Hold::Feet => "Bottom of the box",
            Hold::Middle => "Middle of the box",
            Hold::Origin => "Object centre",
            Hold::Scene => "Scene origin",
        }
    }
}

/// The Set size dialog, while it is open.
struct SetAsk {
    side: Side,
    text: String,
    hold: Hold,
    /// The text is filled in with the current length the first frame.
    fresh: bool,
}

/// The export dialog, while it is open: which format, and what was ticked.
pub(super) struct ExportAsk {
    pub format: Format,
    opts: print::Options,
    thin: bool,
    percent: f32,
}

/// What the person likes for export, kept for the next one in the same run.
#[derive(Clone, Copy)]
struct Memory {
    thin: bool,
    percent: f32,
    z_up: bool,
}

pub struct Printing {
    /// What one unit in the scene is.
    pub unit: Unit,
    /// The size of the model, drawn at the bottom of the view.
    pub readout: bool,
    /// The figures that are on.
    pub figures: Vec<Figure>,
    set: Option<SetAsk>,
    pub(super) export: Option<ExportAsk>,
    /// The dialog for the pair for baking, while it is open (`bakeexport.rs`).
    pub(super) bake: Option<super::bakeexport::Ask>,
    memory: Memory,
}

impl Default for Printing {
    fn default() -> Printing {
        Printing { unit: Unit::Mm, readout: true, figures: Vec::new(), set: None, export: None, bake: None, memory: Memory { thin: false, percent: 50.0, z_up: true } }
    }
}

impl Printing {
    /// `BARRO_PRINT=cm+mini28+mini32+coin+hand+noreadout`: opens in that unit with those figures beside the model, so the captures cover them.
    pub fn from_env() -> Printing {
        let mut p = Printing::default();
        for word in std::env::var("BARRO_PRINT").unwrap_or_default().split('+') {
            if let Some(u) = Unit::from_slug(word) {
                p.unit = u;
            } else if let Some(f) = Figure::from_slug(word) {
                p.figures.push(f);
            } else if word == "noreadout" {
                p.readout = false;
            }
        }
        p
    }

    /// What is saved with the project.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({ "unit": self.unit.slug(), "readout": self.readout, "figures": self.figures.iter().map(|f| f.slug()).collect::<Vec<_>>() })
    }

    /// Takes what a project saved; a project from before printing is in millimetres with nothing beside it.
    pub fn load(&mut self, settings: &serde_json::Value) {
        let p = &settings["print"];
        self.unit = p["unit"].as_str().and_then(Unit::from_slug).unwrap_or_default();
        self.readout = p["readout"].as_bool().unwrap_or(true);
        self.figures = p["figures"].as_array().map(|a| a.iter().filter_map(|s| s.as_str().and_then(Figure::from_slug)).collect()).unwrap_or_default();
        self.set = None;
    }
}

impl BarroApp {
    /// The box round everything that shows, in the scene's unit.
    fn print_box(&self) -> (Vec3, Vec3) {
        let b = scene::bounds(&self.objs, &self.mesh, self.object);
        if b.min.x > b.max.x { (Vec3::ZERO, Vec3::ZERO) } else { (b.min, b.max) }
    }

    /// The figures to draw beside the model, as ghosts: their place on the card and where they stand.
    pub(super) fn figure_draws(&self) -> Vec<Draw> {
        if self.print.figures.is_empty() {
            return Vec::new();
        }
        let (lo, hi) = self.print_box();
        // Each faces the camera about its own vertical, so a figure is never seen edge on.
        let eye = self.cam.view().inverse().transform_point3(Vec3::ZERO) - self.cam.target;
        let yaw = if eye.x.abs() + eye.z.abs() > 1e-6 { eye.x.atan2(eye.z) } else { 0.0 };
        figures::layout(&self.print.figures, self.print.unit.mm(), lo, hi, yaw).into_iter().map(|(f, model)| Draw { id: Some(f.id()), ghost: true, model }).collect()
    }

    /// Once a frame, with the card at hand: a figure that is on and isn't on the card goes over (they are tiny), and one that was turned off
    /// is let go of.
    pub(super) fn figure_upkeep(&mut self, rs: &eframe::egui_wgpu::RenderState) {
        let Some(r) = self.renderer.as_mut() else { return };
        for f in Figure::ALL {
            let on = self.print.figures.contains(&f);
            if on && !r.knows(f.id()) {
                let (pos, tris) = figures::mesh(f);
                r.park_mesh(&rs.device, &rs.queue, f.id(), &SculptMesh::new(pos, tris));
                self.drawn = None;
            } else if !on && r.knows(f.id()) {
                r.forget(f.id());
                self.drawn = None;
            }
        }
    }

    /// A brush size in the world as the size line says it: across, in the scene's unit (the size is the ring's radius in the object's own
    /// units, and the object may be scaled), or points on the screen.
    pub(super) fn size_label(&self, world: bool, size: f32) -> String {
        if world { format!("{} wide", units::length(self.print.unit, size * 2.0 * self.object.matrix3.x_axis.length())) } else { crate::sizemode::label(false, size) }
    }

    /// The size of the model as a pill at the bottom of the view; a click opens Set size.
    pub(super) fn size_readout(&mut self, ui: &mut egui::Ui, rect: Rect) {
        if !self.print.readout {
            return;
        }
        let (lo, hi) = self.print_box();
        let text = units::readout(self.print.unit, hi - lo);
        let galley = ui.painter().layout_no_wrap(text, theme::mono(12.0), pal().text);
        let size = Vec2::new(galley.size().x + 26.0, 24.0);
        let at = Rect::from_min_size(Pos2::new(rect.center().x - size.x / 2.0, rect.top() + 14.0), size);
        let r = ui.interact(at, ui.make_persistent_id("size readout"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(format!(
            "How big the model is: width \u{d7} depth \u{d7} height, in {}, for everything that shows. Click to set its size, or change the unit in View",
            self.print.unit.name().to_lowercase()
        ));
        let p = ui.painter();
        p.rect(at, 12.0, pal().panel.gamma_multiply(0.92), Stroke::new(1.0, if r.hovered() { pal().accent } else { pal().panel_line }), egui::StrokeKind::Inside);
        p.galley(Pos2::new(at.min.x + 13.0, at.center().y - galley.size().y / 2.0), galley, pal().text);
        if r.clicked() {
            self.print_set_open();
        }
    }

    /// Frames the view on the model and the figures beside it, so a figure just turned on is in sight.
    fn frame_with_figures(&mut self) {
        let (lo, hi) = self.print_box();
        let (lo, hi) = figures::reach(&self.print.figures, self.print.unit.mm(), lo, hi);
        self.cam.frame((lo + hi) * 0.5, ((hi - lo).length() * 0.5).max(1e-3));
    }

    /// What View > Size and units holds.
    pub(super) fn units_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu("Size and units", |ui| {
            ui.label(RichText::new("The model's unit (what a 1 is)").font(theme::medium(11.5)).color(pal().text_3));
            for u in Unit::ALL {
                if ui.selectable_label(self.print.unit == u, u.name()).on_hover_text("Only what the sizes are called changes: no point moves. Set size changes the model itself").clicked() && self.print.unit != u {
                    self.print.unit = u;
                    self.files.changed();
                }
            }
            ui.separator();
            if ui.checkbox(&mut self.print.readout, "Show its size").on_hover_text("Width \u{d7} depth \u{d7} height of everything that shows, at the bottom of the view").changed() {
                self.files.changed();
            }
            ui.label(RichText::new("Beside it, to scale").font(theme::medium(11.5)).color(pal().text_3));
            for f in Figure::ALL {
                let mut on = self.print.figures.contains(&f);
                if ui.checkbox(&mut on, f.name()).on_hover_text(f.about()).changed() {
                    if on {
                        self.print.figures.push(f);
                        self.print.figures.sort_by_key(|f| *f as u8 as usize);
                        self.frame_with_figures();
                    } else {
                        self.print.figures.retain(|x| *x != f);
                    }
                    self.drawn = None;
                    self.files.changed();
                }
            }
            ui.separator();
            if ui.button("Set size\u{2026}").on_hover_text("Type a height (or a width, or a depth) and the object scales to it").clicked() {
                self.print_set_open();
                ui.close();
            }
        });
    }

    fn print_set_open(&mut self) {
        self.print.set = Some(SetAsk { side: Side::Height, text: String::new(), hold: Hold::Feet, fresh: true });
    }

    /// Once a frame: the dialogs.
    pub(super) fn print_frame(&mut self, ctx: &Context) {
        self.set_size_dialog(ctx);
        self.export_dialog(ctx);
        self.bake_dialog(ctx);
    }

    fn hold_point(&self, hold: Hold, lo: Vec3, hi: Vec3) -> Vec3 {
        match hold {
            Hold::Feet => Vec3::new((lo.x + hi.x) * 0.5, lo.y, (lo.z + hi.z) * 0.5),
            Hold::Middle => (lo + hi) * 0.5,
            Hold::Origin => self.object.translation.into(),
            Hold::Scene => Vec3::ZERO,
        }
    }

    fn set_size_dialog(&mut self, ctx: &Context) {
        let Some(mut ask) = self.print.set.take() else { return };
        let unit = self.print.unit;
        let b = scene::placed_bounds(&self.mesh, self.object);
        let size = b.max - b.min;
        let name = self.objs.current().name.clone();
        let locked = self.objs.why_not();
        let opening = ask.fresh;
        if opening {
            ask.text = units::number(ask.side.of(size));
            ask.fresh = false;
        }
        let (mut open, mut apply, mut cancel) = (true, false, false);
        crate::modal::Modal::new("Set size").open(&mut open).show(ctx, |ui| {
            ui.set_min_width(300.0);
            ui.label(RichText::new(format!("Scale {name} until one side is the length you type.")).color(pal().text_2));
            ui.add_space(4.0);
            let before = ask.side;
            ui.horizontal(|ui| {
                ui.label("Make the");
                egui::ComboBox::from_id_salt("set size side").selected_text(ask.side.name()).show_ui(ui, |ui| {
                    for s in Side::ALL {
                        ui.selectable_value(&mut ask.side, s, s.name());
                    }
                });
                ui.label("exactly");
                let mut edit = egui::TextEdit::singleline(&mut ask.text).desired_width(70.0).show(ui);
                // The length is ready to be typed over the first time the dialog is up.
                if opening {
                    edit.response.request_focus();
                    edit.state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(ask.text.chars().count()))));
                    edit.state.store(ui.ctx(), edit.response.id);
                }
                ui.label(unit.short());
            });
            if before != ask.side {
                ask.text = units::number(ask.side.of(size));
            }
            ui.horizontal(|ui| {
                ui.label("Hold still");
                egui::ComboBox::from_id_salt("set size hold").selected_text(ask.hold.name()).show_ui(ui, |ui| {
                    for h in Hold::ALL {
                        ui.selectable_value(&mut ask.hold, h, h.name());
                    }
                });
            });
            let wanted = units::parse(&ask.text, unit, unit);
            let k = wanted.and_then(|w| units::scale_for(size, ask.side, w));
            ui.add_space(4.0);
            match (k, locked) {
                (_, Some(why)) => {
                    ui.label(RichText::new(why).color(pal().warn));
                }
                (None, _) => {
                    ui.label(RichText::new(if wanted.is_some() { "That isn't a size this model can be." } else { "Type a length, like 28 or 2.8 cm." }).color(pal().warn));
                }
                (Some(k), None) => {
                    let after = size * k;
                    ui.label(RichText::new(format!("Now {}", units::readout(unit, size))).font(theme::mono(11.5)).color(pal().text_3));
                    ui.label(RichText::new(format!("Then {}  (\u{d7} {})", units::readout(unit, after), units::number(k))).font(theme::mono(11.5)).color(pal().text));
                }
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let ok = k.is_some() && locked.is_none();
                if ui.add_enabled(ok, egui::Button::new("Set size")).on_hover_text("One undo step").clicked() || (ok && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                    apply = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });
        if apply {
            let wanted = units::parse(&ask.text, unit, unit);
            if let Some(k) = wanted.and_then(|w| units::scale_for(size, ask.side, w)) {
                let pivot = self.hold_point(ask.hold, b.min, b.max);
                let old = self.object;
                let new = units::scaled_about(old, pivot, k);
                let scale = new.matrix3.x_axis.length();
                if (1e-5..=1e5).contains(&scale) {
                    self.object = new;
                    self.history.push_place(old, new, "Set size");
                    self.files.changed();
                    self.rev += 1;
                    self.drawn = None;
                    self.files.say(format!("{name} is now {}", units::readout(unit, size * k)));
                    // The view follows the model to its new size, so it isn't left with the camera inside it or a speck in the distance.
                    let (lo, hi) = self.print_box();
                    self.cam.frame((lo + hi) * 0.5, ((hi - lo).length() * 0.5).max(1e-3));
                } else {
                    self.files.say("That would scale the object further than it can go");
                }
            }
            return;
        }
        if open && !cancel {
            self.print.set = Some(ask);
        }
    }

    // ------------------------------------------------------------------------------------------------------------------------------
    // Export for printers

    /// Whether any object that would be exported has what `f` says.
    fn export_any(&self, f: impl Fn(&SculptMesh) -> bool) -> bool {
        (0..self.objs.len()).filter(|&i| self.objs.exported(i)).any(|i| f(self.mesh_of_object(i)))
    }

    /// Opens the dialog for a format that has options (STL, 3MF and OBJ); the others go straight to the file picker.
    pub(super) fn export_options_open(&mut self, format: Format) {
        let hidden = self.export_any(|m| m.hide.any());
        let sets = self.export_any(|m| m.sets.any());
        let m = self.print.memory;
        let opts = print::Options {
            from: self.print.unit,
            // Slicers read an STL's numbers as millimetres, a 3MF says its unit so it keeps the scene's, and a glTF is metres by its spec.
            to: match format {
                Format::Threemf => self.print.unit,
                Format::Gltf => Unit::M,
                _ => Unit::Mm,
            },
            // An OBJ and a glTF are y up, as Barro is; a slicer's formats stand the model on its z.
            z_up: !matches!(format, Format::Obj | Format::Gltf) && m.z_up,
            visible_only: hidden,
            decimate: None,
            merge: false,
            sets: sets && format != Format::Stl,
        };
        self.print.export = Some(ExportAsk { format, opts, thin: m.thin, percent: m.percent });
    }

    /// What the chosen options come to for the file about to be written, if there is one.
    pub(super) fn export_choices(&mut self) -> Option<(Kind, print::Options)> {
        let ask = self.print.export.take()?;
        let kind = match ask.format {
            Format::Stl => Kind::Stl,
            Format::Obj => Kind::Obj,
            Format::Gltf => Kind::Gltf,
            _ => Kind::Threemf,
        };
        let mut opts = ask.opts;
        opts.from = self.print.unit;
        opts.decimate = ask.thin.then_some(ask.percent);
        self.print.memory = Memory { thin: ask.thin, percent: ask.percent, z_up: if matches!(ask.format, Format::Obj | Format::Gltf) { self.print.memory.z_up } else { opts.z_up } };
        Some((kind, opts))
    }

    /// How many triangles the file will hold, before it is thinned.
    fn export_tris(&self, visible_only: bool) -> usize {
        (0..self.objs.len()).filter(|&i| self.objs.exported(i)).map(|i| {
            let m = self.mesh_of_object(i);
            if visible_only { m.hide.visible(m.tris.len()) } else { m.tris.len() }
        }).sum()
    }

    fn export_dialog(&mut self, ctx: &Context) {
        let Some(mut ask) = self.print.export.take() else { return };
        let hidden = self.export_any(|m| m.hide.any());
        let sets = self.export_any(|m| m.sets.any());
        let objects = (0..self.objs.len()).filter(|&i| self.objs.exported(i)).count();
        let (lo, hi) = self.print_box();
        let tris = self.export_tris(ask.opts.visible_only);
        let (title, what) = match ask.format {
            Format::Stl => ("Export as STL", "STL"),
            Format::Obj => ("Export as OBJ", "OBJ"),
            Format::Gltf => ("Export as glTF", "glTF"),
            _ => ("Export as 3MF", "3MF"),
        };
        let picking = self.picking_a_file();
        let (mut open, mut go) = (true, false);
        crate::modal::Modal::new(title).open(&mut open).show(ctx, |ui| {
            ui.set_min_width(340.0);
            let o = &mut ask.opts;
            ui.horizontal(|ui| {
                ui.label("Sizes in the file are in");
                egui::ComboBox::from_id_salt("export unit").selected_text(o.to.name()).show_ui(ui, |ui| {
                    for u in Unit::ALL {
                        ui.selectable_value(&mut o.to, u, u.name());
                    }
                });
            });
            let note = match ask.format {
                Format::Threemf => "A 3MF says its unit inside, so a slicer reads the size right.",
                Format::Gltf => "A glTF is in metres by its spec: leave it so for a game engine or a viewer.",
                _ => "This format has no unit of its own: slicers read the numbers as millimetres.",
            };
            ui.label(RichText::new(note).font(theme::medium(11.5)).color(pal().text_3));
            ui.add_space(4.0);
            let up = if ask.format == Format::Gltf { "Barro has y up, and so has glTF, so leave this off unless the other program wants z up. It turns the model a quarter turn" } else { "Barro has y up; a slicer has z up. This turns the model a quarter turn so it stands on the bed the way it stands here" };
            ui.checkbox(&mut o.z_up, if ask.format == Format::Gltf { "Turn it to z up" } else { "Stand it up for the printer" }).on_hover_text(up);
            if hidden {
                ui.checkbox(&mut o.visible_only, "Leave out what's hidden").on_hover_text("Triangles you've hidden aren't written; the points only they used go too");
            }
            ui.horizontal(|ui| {
                ui.checkbox(&mut ask.thin, "Thin it to").on_hover_text("Fewer triangles on the copy that's written, with sharp edges kept. The model in the window isn't touched");
                ui.add_enabled(ask.thin, egui::Slider::new(&mut ask.percent, 5.0..=95.0).suffix("%").integer());
            });
            if matches!(ask.format, Format::Threemf | Format::Gltf) && objects > 1 {
                ui.checkbox(&mut o.merge, "Join the objects into one").on_hover_text("Off, each object is its own part in the file and the slicer or engine can move them apart");
            }
            if ask.format == Format::Gltf && self.export_any(|m| m.skin().is_some()) {
                let why = if ask.thin { "Thinning makes new triangles, so the maps are left out of this one." } else if o.merge && objects > 1 { "Joined into one, the objects have nowhere to keep their own maps, so they are left out." } else { "It is painted: its maps, UVs and materials go in the glTF, and face sets don't (the materials are its painting's)." };
                ui.label(RichText::new(why).font(theme::medium(11.5)).color(pal().text_3));
            }
            if sets && ask.format != Format::Stl {
                let (label, tip) = if ask.format == Format::Obj {
                    ("Keep face sets as groups", "Each face set is a group of its own in the OBJ")
                } else if ask.format == Format::Gltf {
                    ("Keep face sets as materials", "Each face set is a primitive of its own in the glTF, with a material of its colour")
                } else {
                    ("Keep face sets as materials", "Each face set is a colour of its own in the 3MF, which a slicer can print apart or ignore")
                };
                ui.checkbox(&mut o.sets, label).on_hover_text(tip);
            }
            ui.add_space(6.0);
            let factor = o.from.to(o.to, 1.0);
            let share = if ask.thin { ask.percent / 100.0 } else { 1.0 };
            ui.label(RichText::new(format!("{}, about {} triangles", units::readout(o.to, (hi - lo) * factor), crate::io::group_digits((tris as f32 * share) as usize))).font(theme::mono(11.5)).color(pal().text_2));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(!picking, egui::Button::new(format!("Export {what}\u{2026}"))).on_hover_text("Choose where it goes").clicked() {
                    go = true;
                }
            });
        });
        if go {
            let f = ask.format;
            self.print.export = Some(ask);
            self.pick_export(ctx, f);
        } else if open {
            self.print.export = Some(ask);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_unit_figures_and_readout_come_back_from_a_saved_project() {
        let mut p = Printing::default();
        p.unit = Unit::Cm;
        p.readout = false;
        p.figures = vec![Figure::Mini32, Figure::Hand];
        let saved = serde_json::json!({ "print": p.to_json(), "tool": "Clay" });
        let mut q = Printing::default();
        q.load(&saved);
        assert_eq!((q.unit, q.readout, q.figures.clone()), (Unit::Cm, false, vec![Figure::Mini32, Figure::Hand]));
        // A project from before printing is in millimetres, with the readout on and nothing beside the model.
        q.load(&serde_json::json!({ "tool": "Clay" }));
        assert_eq!((q.unit, q.readout, q.figures.len()), (Unit::Mm, true, 0));
        // A figure this build doesn't know is left out rather than failing the open.
        q.load(&serde_json::json!({ "print": { "figures": ["mini32", "dragon"] } }));
        assert_eq!(q.figures, vec![Figure::Mini32]);
    }
}
