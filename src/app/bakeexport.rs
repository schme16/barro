//! **Export > For baking** (the window's side of `baking.rs`): the dialog that asks which parts, where the low comes from and whether to move the parts apart,
//! then the file dialog, then a worker (`start_bake` in `files.rs`) writes `name_low.glb` and `name_high.glb`.

use egui::{Context, RichText};

use super::BarroApp;
use crate::baking::{self, HighFrom, LowFrom, Parts, Size};
use crate::decimate::Target;
use crate::io::group_digits;
use crate::theme::{self, pal};
use crate::units::Unit;

/// Where the low comes from, as the dialog has it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LowChoice {
    Thin,
    Level,
    /// A quad retopology of each object (`retopo.rs`).
    Quads,
}

/// The dialog, while it is open.
pub(super) struct Ask {
    parts: Parts,
    high: HighFrom,
    low: LowChoice,
    /// A level of the levels, counted from 0, for `LowChoice::Level`.
    level: usize,
    /// How many triangles the lows come to in all, for `LowChoice::Thin`.
    tris: usize,
    /// How many quads each object's low comes to, for `LowChoice::Quads`.
    quads: usize,
    /// The fewest triangles any part of a thinned low gets.
    min_tris: usize,
    /// A count of its own for an object: its name, whether it has one, and the count (triangles, or quads for a quad retopology).
    budgets: Vec<(String, bool, usize)>,
    /// How big the model comes out in the files.
    size: Size,
    sets_as_seams: bool,
    /// About how many UV islands the low is cut into (0 for many small planar charts).
    islands: usize,
    /// Cut the UVs along the seam lines drawn with the Lines tool.
    seam_lines: bool,
    /// The quad retopology follows the guide lines drawn with the Lines tool.
    guide_lines: bool,
    visible_only: bool,
    explode: bool,
    side: u32,
    /// What the scene has, taken when the dialog opened.
    facts: Facts,
    /// The file dialog is open for this.
    picking: bool,
}

/// What the objects that would be exported have.
#[derive(Clone, Default)]
struct Facts {
    objects: usize,
    /// The objects' names, and how tall everything is (y, in the scene's unit).
    names: Vec<String>,
    height: f32,
    sets: bool,
    hidden: bool,
    /// How many seam lines the objects have, and their guide lines as polylines where each object stands.
    seams: usize,
    guides: Vec<Vec<glam::Vec3>>,
    /// The most levels any object has (0 when none has any).
    levels: usize,
    /// Whether any object stands below its top level.
    below_top: bool,
    /// Triangles as sculpted, and with every object at its top level.
    sculpt_tris: usize,
    top_tris: usize,
    /// Triangles with every object at each of its levels (an object with fewer levels counts its own top).
    level_tris: Vec<usize>,
}

impl Ask {
    /// What the dialog came to, for the worker. `from` is the scene's unit; a glTF is in metres.
    pub(super) fn options(&self, from: Unit) -> baking::Options {
        let budgets: Vec<(String, usize)> = self.budgets.iter().filter(|b| b.1).map(|b| (b.0.clone(), b.2)).collect();
        let low = match self.low {
            LowChoice::Level if self.facts.levels > 1 => LowFrom::Level(self.level),
            LowChoice::Quads => {
                let mut maker = crate::retopo::QuadLow::new(self.quads);
                maker.budgets = budgets.clone();
                if self.guide_lines {
                    maker.options.guides = self.facts.guides.clone();
                }
                LowFrom::Made(std::sync::Arc::new(maker))
            }
            _ => LowFrom::Decimate(Target::Tris(self.tris)),
        };
        baking::Options {
            parts: if self.facts.sets { self.parts } else { Parts::Objects },
            high: self.high,
            low,
            explode: self.explode.then_some(0.1),
            size: self.size,
            min_tris: self.min_tris,
            budgets,
            side: self.side,
            sets_as_seams: self.sets_as_seams,
            islands: self.islands,
            seam_lines: self.seam_lines && self.facts.seams > 0,
            visible_only: self.visible_only,
            from,
            to: Unit::M,
        }
    }
}

impl BarroApp {
    /// Opens the dialog for the objects that would be exported.
    pub(super) fn bake_open(&mut self) {
        let mut f = Facts::default();
        let objects: Vec<usize> = (0..self.objs.len()).filter(|&i| self.objs.exported(i)).collect();
        let objects = if objects.is_empty() { vec![self.objs.active] } else { objects };
        f.objects = objects.len();
        f.names = objects.iter().map(|&i| self.objs.list[i].name.clone()).collect();
        let b = super::scene::bounds(&self.objs, &self.mesh, self.object);
        f.height = if b.min.y > b.max.y { 0.0 } else { b.max.y - b.min.y };
        let mut per_level: Vec<Vec<usize>> = Vec::new();
        for &i in &objects {
            let m = self.mesh_of_object(i);
            // The slots dynamic topology left empty count here (the counts are about, and counting them would walk every triangle in the frame).
            let tris = m.tris.len();
            f.sets |= m.sets.any();
            f.hidden |= m.hide.any();
            f.seams += m.lines.iter().filter(|l| l.purpose == crate::lines::Purpose::Seam).count();
            let at = if i == self.objs.active { self.object } else { self.objs.list[i].transform };
            f.guides.extend(crate::lines::polylines(&m.lines, crate::lines::Purpose::Guide, m).into_iter().map(|g| g.into_iter().map(|p| at.transform_point3(p)).collect::<Vec<_>>()));
            f.sculpt_tris += tris;
            match &m.multi {
                Some(multi) => {
                    let (now, top) = (multi.current, multi.top());
                    f.below_top |= now < top;
                    f.levels = f.levels.max(multi.levels.len());
                    f.top_tris += tris * 4usize.pow((top - now) as u32);
                    per_level.push((0..multi.levels.len()).map(|l| if l >= now { tris * 4usize.pow((l - now) as u32) } else { tris / 4usize.pow((now - l) as u32) }).collect());
                }
                None => {
                    f.top_tris += tris;
                    per_level.push(vec![tris]);
                }
            }
        }
        f.level_tris = (0..f.levels).map(|l| per_level.iter().map(|p| p[l.min(p.len() - 1)]).sum()).collect();
        let high_tris = if f.below_top { f.top_tris } else { f.sculpt_tris };
        let ask = Ask {
            parts: if f.sets { Parts::FaceSets } else { Parts::Objects },
            high: HighFrom::TopLevel,
            low: if f.levels > 1 { LowChoice::Level } else { LowChoice::Thin },
            level: 0,
            tris: (high_tris / 50).clamp(500, 20_000).min(high_tris.max(1)),
            quads: (high_tris / 200).clamp(200, 5_000).min(crate::retopo::most_quads(high_tris)),
            min_tris: 200,
            budgets: f.names.iter().map(|n| (n.clone(), false, 500)).collect(),
            size: Size::Scene,
            sets_as_seams: true,
            islands: 10,
            seam_lines: true,
            guide_lines: true,
            visible_only: f.hidden,
            explode: false,
            side: 2048,
            facts: f,
            picking: false,
        };
        self.print.bake = Some(ask);
    }

    /// A recipe's export for baking: the dialog's own starting choices, with the low as the recipe says (the high thinned to `triangles`, or a quad
    /// retopology of `quads` for each object), the size, the floor and the objects' own counts, and the map's size, written beside `path`. Says why when it can't start.
    pub(super) fn bake_recipe(&mut self, ctx: &Context, b: &crate::recipe::Bake) -> Result<(), String> {
        let (path, triangles, quads, side, explode, objects_only) = (b.path.clone(), b.triangles, b.quads, b.side, b.explode, b.objects_only);
        self.bake_open();
        let Some(ask) = &mut self.print.bake else { return Err("the export for baking wouldn't open".to_string()) };
        if let Some(u) = b.unit {
            ask.size = Size::Unit(u);
        }
        if let Some(h) = b.height {
            ask.size = Size::Height(h);
        }
        if let Some(m) = b.min_triangles {
            ask.min_tris = m;
        }
        for (name, count) in &b.budgets {
            match ask.budgets.iter_mut().find(|e| e.0.eq_ignore_ascii_case(name)) {
                Some(e) => (e.1, e.2) = (true, *count),
                // Said anyway, so the export can say there is no such object.
                None => ask.budgets.push((name.clone(), true, *count)),
            }
        }
        // (The dialog turns the high to the sculpt when no object stands below its top level, as it is drawn.)
        if !ask.facts.below_top {
            ask.high = HighFrom::Sculpt;
        }
        let most = ask.facts.sculpt_tris.max(ask.facts.top_tris).max(64);
        if let Some(t) = triangles {
            ask.low = LowChoice::Thin;
            ask.tris = t.min(most);
        }
        if let Some(q) = quads {
            ask.low = LowChoice::Quads;
            ask.quads = q.min(crate::retopo::most_quads(most)).max(24);
        }
        if let Some(s) = side {
            ask.side = s;
        }
        if let Some(n) = b.islands {
            ask.islands = n;
        }
        ask.explode = explode;
        if objects_only {
            ask.parts = Parts::Objects;
        }
        self.start_bake(ctx, path);
        if self.files.working() { Ok(()) } else { Err("Barro wouldn't start the export for baking (an undo is still going in)".to_string()) }
    }

    /// Once a frame, from `print_frame`: the dialog, if it is open.
    pub(super) fn bake_dialog(&mut self, ctx: &Context) {
        let Some(mut ask) = self.print.bake.take() else { return };
        let picking = self.picking_a_file();
        if ask.picking && !picking {
            // The file dialog was backed out of: the choices are still here.
            ask.picking = false;
        }
        if ask.picking {
            self.print.bake = Some(ask);
            return;
        }
        let (mut open, mut go) = (true, false);
        crate::modal::Modal::new("Export for baking").open(&mut open).show(ctx, |ui| {
            ui.set_min_width(380.0);
            let note = |ui: &mut egui::Ui, text: &str| {
                ui.label(RichText::new(text).font(theme::medium(11.5)).color(pal().text_3));
            };
            note(ui, "Writes name_low.glb and name_high.glb. Each part is called the same in both (the high with _high after it), so Umber's bake matches them by name.");
            ui.add_space(6.0);
            ui.label("A part is");
            ui.radio_value(&mut ask.parts, Parts::Objects, "an object").on_hover_text("Each object in the scene is one low and one high");
            ui.add_enabled_ui(ask.facts.sets, |ui| {
                ui.radio_value(&mut ask.parts, Parts::FaceSets, "a face set of an object").on_hover_text("Each face set of each object is a part of its own, with what is in no set as the object's rest");
            });
            ui.add_space(6.0);
            ui.label("The high is");
            let top = format!("the top level (about {} triangles)", group_digits(ask.facts.top_tris));
            ui.add_enabled_ui(ask.facts.below_top, |ui| {
                ui.radio_value(&mut ask.high, HighFrom::TopLevel, top).on_hover_text("An object standing below its top level is stepped up to it on the copy that is written");
            });
            if !ask.facts.below_top {
                ask.high = HighFrom::Sculpt;
            }
            ui.radio_value(&mut ask.high, HighFrom::Sculpt, format!("the sculpt as it is ({} triangles)", group_digits(ask.facts.sculpt_tris)));
            ui.add_space(6.0);
            ui.label("The low is");
            if ask.facts.levels > 1 {
                ui.radio_value(&mut ask.low, LowChoice::Level, "a level of the levels").on_hover_text("The same level of every object, always below the high; one with no level there is thinned to a quarter instead");
                if ask.low == LowChoice::Level {
                    ui.horizontal(|ui| {
                        ui.add_space(20.0);
                        egui::ComboBox::from_id_salt("bake level").selected_text(format!("Level {} ({} triangles)", ask.level + 1, group_digits(ask.facts.level_tris.get(ask.level).copied().unwrap_or(0)))).show_ui(ui, |ui| {
                            for l in 0..ask.facts.levels - 1 {
                                ui.selectable_value(&mut ask.level, l, format!("Level {} ({} triangles)", l + 1, group_digits(ask.facts.level_tris[l])));
                            }
                        });
                    });
                }
            } else if ask.low == LowChoice::Level {
                ask.low = LowChoice::Thin;
            }
            ui.radio_value(&mut ask.low, LowChoice::Thin, "the high thinned").on_hover_text("Fewer triangles on a copy, with the borders of face sets and sharp corners kept");
            if ask.low == LowChoice::Thin {
                ui.horizontal(|ui| {
                    ui.add_space(20.0);
                    let most = ask.facts.sculpt_tris.max(ask.facts.top_tris).max(64);
                    ui.add(egui::DragValue::new(&mut ask.tris).range(24..=most).speed(50.0).suffix(" triangles"));
                    ui.label(RichText::new("in all, shared out by size").font(theme::medium(11.5)).color(pal().text_3));
                });
                ui.horizontal(|ui| {
                    ui.add_space(20.0);
                    ui.label("No part under");
                    ui.add(egui::DragValue::new(&mut ask.min_tris).range(0..=5_000).speed(10.0).suffix(" triangles")).on_hover_text("A small part (an eye, a tooth) keeps at least this many, and the bigger ones share what is left. A part whose high has fewer keeps what it has");
                });
            }
            ui.radio_value(&mut ask.low, LowChoice::Quads, "a quad retopology").on_hover_text("Each object remade as clean quads that follow its face set borders and sharp edges, then split into triangles for the file. Takes a few seconds an object");
            if ask.low == LowChoice::Quads {
                ui.horizontal(|ui| {
                    ui.add_space(20.0);
                    let most = crate::retopo::most_quads(ask.facts.sculpt_tris.max(ask.facts.top_tris).max(64));
                    ui.add(egui::DragValue::new(&mut ask.quads).range(24..=most.max(24)).speed(20.0).suffix(" quads"));
                    ui.label(RichText::new("for each object").font(theme::medium(11.5)).color(pal().text_3));
                });
                if !ask.facts.guides.is_empty() {
                    ui.horizontal(|ui| {
                        ui.add_space(20.0);
                        ui.checkbox(&mut ask.guide_lines, format!("Loops follow guide lines ({})", ask.facts.guides.len())).on_hover_text("An edge loop of the new low runs along each guide line drawn on the model with the Lines tool");
                    });
                }
            }
            if ask.facts.names.len() > 1 && matches!(ask.low, LowChoice::Thin | LowChoice::Quads) {
                let on = ask.budgets.iter().filter(|b| b.1).count();
                let unit = if ask.low == LowChoice::Quads { "quads" } else { "triangles" };
                ui.collapsing(if on > 0 { format!("A count for one object ({on})") } else { "A count for one object".to_string() }, |ui| {
                    note(ui, "An object with its own count gets exactly that, taken out of the total before the rest is shared.");
                    for b in &mut ask.budgets {
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut b.1, &b.0);
                            ui.add_enabled(b.1, egui::DragValue::new(&mut b.2).range(24..=100_000).speed(10.0).suffix(format!(" {unit}")));
                        });
                    }
                });
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("UVs for maps of");
                egui::ComboBox::from_id_salt("bake side").selected_text(format!("{0} \u{d7} {0}", ask.side)).show_ui(ui, |ui| {
                    for s in [512u32, 1024, 2048, 4096] {
                        ui.selectable_value(&mut ask.side, s, format!("{s} \u{d7} {s}"));
                    }
                });
            });
            ui.horizontal(|ui| {
                ui.label("About");
                ui.add(egui::DragValue::new(&mut ask.islands).range(0..=1000).speed(0.2)).on_hover_text("How many islands the UVs are cut into in all, each laid flat with as little stretch as it will go: about 10 suits a creature. Seams go where a person would put them (creases, the back and underside, face set borders and seam lines), and a part with its own face set or object gets at least one. 0 keeps many small planar charts instead");
                ui.label("UV islands");
            });
            if ask.facts.sets {
                ui.checkbox(&mut ask.sets_as_seams, "Cut the UVs along face set borders").on_hover_text("A chart of the UVs stops where one face set meets another, so each set can be painted and bent on its own");
            }
            let seams = ask.facts.seams;
            ui.add_enabled(seams > 0, egui::Checkbox::new(&mut ask.seam_lines, if seams > 0 { format!("Cut along seam lines ({seams})") } else { "Cut along seam lines".to_string() }))
                .on_hover_text("A chart of the UVs stops along each seam line drawn on the model with the Lines tool (choose Seam), so no chart crosses it. With none drawn this is off");
            if ask.facts.hidden {
                ui.checkbox(&mut ask.visible_only, "Leave out what's hidden");
            }
            ui.checkbox(&mut ask.explode, "Move the parts apart").on_hover_text("Each low and its high move together until no part's box touches another's, so a baker that ignores names can't pick up a neighbour. Off, the parts stay where they are and the names do the matching");
            ui.add_space(6.0);
            let scene_unit = self.print.unit;
            ui.horizontal(|ui| {
                ui.label("One unit of the model is");
                let name = |s: Size| match s {
                    Size::Scene => format!("the scene's ({})", scene_unit.short()),
                    Size::Unit(u) => format!("1 {}", u.short()),
                    Size::Height(_) => "set by the height".to_string(),
                };
                egui::ComboBox::from_id_salt("bake size").selected_text(name(ask.size)).show_ui(ui, |ui| {
                    ui.selectable_value(&mut ask.size, Size::Scene, name(Size::Scene)).on_hover_text("As File > Export > glTF does, and as the size shown in the view says");
                    for u in [Unit::Mm, Unit::Cm, Unit::M, Unit::In] {
                        ui.selectable_value(&mut ask.size, Size::Unit(u), name(Size::Unit(u))).on_hover_text("Reads every 1 in the model as this, whatever the scene's unit says. A model about 3 across that is meant to be 3 m: choose 1 m");
                    }
                    if !matches!(ask.size, Size::Height(_)) && ui.selectable_label(false, "set by the height").on_hover_text("Scales the model so it is this tall, from its lowest point to its highest").clicked() {
                        ask.size = Size::Height(1.7);
                    }
                });
            });
            if let Size::Height(h) = &mut ask.size {
                ui.horizontal(|ui| {
                    ui.add_space(20.0);
                    ui.add(egui::DragValue::new(h).range(0.001..=1000.0).speed(0.02).suffix(" m tall"));
                });
            }
            let tall = match ask.size {
                Size::Scene => Some(scene_unit.to(Unit::M, ask.facts.height)),
                Size::Unit(u) => Some(u.to(Unit::M, ask.facts.height)),
                Size::Height(h) => Some(h),
            };
            if let Some(t) = tall {
                note(ui, &format!("In metres, y up, like any glTF: the model comes out {} tall in both files.", crate::units::length(Unit::M, t)));
            }
            ui.add_space(6.0);
            if ui.add_enabled(!picking, egui::Button::new("Export\u{2026}")).on_hover_text("Choose where it goes").clicked() {
                go = true;
            }
        });
        if go {
            ask.picking = true;
            self.print.bake = Some(ask);
            self.pick_bake(ctx);
        } else if open {
            self.print.bake = Some(ask);
        }
    }
}
