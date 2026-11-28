//! The window: a full-bleed sculpting view under a slim top bar.

use std::time::Instant;

use egui::{Color32, Margin, Pos2, Rect, Sense, Stroke as Line, Vec2};
use glam::Vec3;

use crate::automask::{Auto, Curve};
use crate::history::{self, History};
use crate::brush::{Before, Dab, Dirty, Step, Stroke, Tool};
use crate::camera::{OrbitCamera, Turning};
use crate::mask_ui::{Ask, MaskTools, Pick};
use crate::mesh::SculptMesh;
use crate::pen::{PenInput, PressureCurve};
use crate::pills::Pill;
use crate::strokepath::{self, Spot, Walker};
use crate::renderer::{Globals, Renderer};
use crate::theme::{self, pal};
use crate::view::{Look, SILHOUETTE_GROUND, View};

mod bench_step;
mod files;
mod levels;
mod levels_bench;
mod undo;
mod updater;

/// How long a frame's dabs may take before they're spaced wider (the rest of the frame needs time too).
const DAB_BUDGET_MS: f32 = 6.0;

/// The detail levels a new sphere can start at.
const LEVELS: [(u32, &str); 5] = [(5, "20k"), (6, "80k"), (7, "330k"), (8, "1.3M"), (9, "5.2M")];

/// How a drag that isn't sculpting moves the view.
#[derive(Clone, Copy, PartialEq)]
enum Nav {
    Orbit,
    Pan,
    Zoom,
}

/// What a pill turns off.
#[derive(Clone, Copy)]
enum Switch {
    Mirror,
    Backface,
    Curve,
}

struct Active {
    stroke: Stroke,
    /// Goes along the pen's path laying dabs, carrying the gap since the last one between frames.
    walker: Walker,
    /// Grab: the depth of the plane it drags in.
    grab_depth: f32,
}

/// What the last frames cost, for the overlay and the bench.
#[derive(Default)]
struct Stats {
    brush_ms: f32,
    finish_ms: f32,
    /// Undo or redo on the UI thread this frame, for the bench.
    undo_ms: f32,
    upload_bytes: usize,
    /// What the last draw took the card (only measured by the bench).
    draw_ms: f32,
    /// The same by the card's own clock, where it has timestamp queries.
    draw_gpu_ms: Option<f32>,
    /// What the window's thread spent on saving this frame (only measured by the bench).
    save_ms: f32,
    frame_ms: f32,
    /// What the window's thread spent on the whole frame, from the start of `ui` to its end (the level bench reads it).
    work_ms: f32,
    last_frame: Option<Instant>,
}

pub struct BarroApp {
    mesh: SculptMesh,
    level: u32,
    renderer: Option<Renderer>,
    mesh_new: bool,
    /// The new mesh replaces one on the card, so it's sent a slice a frame instead of at once.
    stream_new: bool,
    /// Subdivision levels: a step under way on a worker (`app/levels.rs`).
    levels: levels::Levels,
    levels_bench: Option<levels_bench::LevelsBench>,
    cam: OrbitCamera,
    pen: PenInput,
    /// What the pen reported since the frame before, as the strength each reading presses with.
    readings: Vec<f32>,
    /// What a dab has been costing, in ms (smoothed), so a frame's dabs fit its budget.
    dab_ms: f32,
    curve: PressureCurve,
    tool: Tool,
    /// Brush size on screen, in points, as sculpting apps keep it.
    radius: f32,
    /// Each brush keeps its own strength, so Shift smooths at Smooth's and Ctrl masks at Mask's.
    strengths: [f32; Tool::ALL.len()],
    mirror: bool,
    /// What a stroke protects for itself (backface, cavity, peaks), apart from the painted mask.
    auto: Auto,
    /// Which look, silhouette and wireframe are on.
    view: View,
    mask_tools: MaskTools,
    active: Option<Active>,
    nav: Option<Nav>,
    dirty: Dirty,
    spare: Before,
    /// Undo and redo, packed on a worker inside a memory budget (`history.rs`).
    history: History,
    undo_settings: history::Settings,
    stats: Stats,
    show_stats: bool,
    /// The last view drawn, so a frame where nothing moved doesn't draw it again.
    drawn: Option<([u32; 2], Vec<u8>)>,
    bench: Option<crate::bench::Bench>,
    /// When the bench started waiting for autosave to go quiet.
    bench_wait: Option<Instant>,
    files: files::Files,
    updater: updater::Updater,
}

impl BarroApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> BarroApp {
        theme::install(&cc.egui_ctx, false);
        let bench = crate::bench::Bench::from_env();
        // BARRO_LEVEL picks the detail a window opens at (the captures use it).
        let level = bench.as_ref().map_or_else(|| std::env::var("BARRO_LEVEL").ok().and_then(|l| l.parse().ok()).unwrap_or(7), |b| b.level);
        let mesh = SculptMesh::icosphere(level, 1.0);
        let mut cam = OrbitCamera::default();
        let b = mesh.bounds();
        cam.frame(b.centre(), b.radius());
        let renderer = cc.wgpu_render_state.as_ref().map(|rs| Renderer::new(&rs.device, &rs.queue));
        if renderer.is_none() {
            log::error!("no wgpu render state: Barro needs the wgpu renderer");
        }
        if let Some(rs) = &cc.wgpu_render_state {
            let info = rs.adapter.get_info();
            log::info!("GPU: {} ({:?}, {:?})", info.name, info.backend, info.device_type);
        }
        let mut renderer = renderer;
        if let Some(r) = &mut renderer {
            r.time_draws = bench.is_some();
        }
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let on = bench.is_none();
        let files = files::Files::new(on || bench.as_ref().is_some_and(|b| b.save));
        let undo_settings = history::Settings::load();
        let mut app = BarroApp {
            mesh,
            level,
            renderer,
            mesh_new: true,
            stream_new: false,
            levels: Default::default(),
            levels_bench: None,
            cam,
            pen: PenInput::start(cc.egui_ctx.clone()),
            readings: Vec::new(),
            dab_ms: 0.05,
            curve: PressureCurve::default(),
            // BARRO_TOOL=clay opens with that brush picked (the bench and the captures use it).
            tool: std::env::var("BARRO_TOOL").ok().and_then(|n| Tool::parse(&n)).unwrap_or(Tool::Draw),
            radius: 60.0,
            strengths: {
                let mut s = [0.5; Tool::ALL.len()];
                s[Tool::Mask as usize] = 1.0;
                s
            },
            mirror: true,
            auto: Auto::from_env(),
            view: View::from_env(),
            mask_tools: MaskTools::default(),
            active: None,
            nav: None,
            dirty,
            spare: Before::default(),
            history: {
                let ctx = cc.egui_ctx.clone();
                History::new(undo_settings.budget(), move || ctx.request_repaint())
            },
            undo_settings,
            stats: Stats::default(),
            show_stats: true,
            drawn: None,
            bench,
            bench_wait: None,
            files,
            updater: updater::Updater::new(on),
        };
        app.levels_bench = app.bench.as_ref().and_then(|_| levels_bench::LevelsBench::from_env());
        app.files_start(&cc.egui_ctx);
        app.update_start(&cc.egui_ctx);
        app
    }

    fn new_sphere(&mut self, level: u32) {
        self.mesh = SculptMesh::icosphere(level, 1.0);
        self.files.pos_cache = crate::io::snapshot::PageCache::build(&self.mesh.pos);
        self.files.mask_cache = Default::default();
        self.level = level;
        self.mesh_new = true;
        self.levels.cancel();
        self.dirty.begin(self.mesh.pos.len());
        self.history.clear();
        self.active = None;
        self.mask_tools.reset();
    }

    /// A ray through a point of the view.
    fn ray(&self, rect: Rect, p: Pos2) -> (Vec3, Vec3) {
        let aspect = rect.width() / rect.height().max(1.0);
        let inv = (self.cam.projection(aspect) * self.cam.view()).inverse();
        let x = (p.x - rect.min.x) / rect.width() * 2.0 - 1.0;
        let y = 1.0 - (p.y - rect.min.y) / rect.height() * 2.0;
        let near = inv.project_point3(Vec3::new(x, y, 0.0));
        let far = inv.project_point3(Vec3::new(x, y, 1.0));
        (near, (far - near).normalize())
    }

    fn hit(&self, rect: Rect, p: Pos2) -> Option<Vec3> {
        let (o, d) = self.ray(rect, p);
        self.mesh.raycast(o, d).map(|(t, _)| o + d * t)
    }

    /// The tool a stroke uses, fixed when it begins: Ctrl paints the mask and Shift smooths,
    /// whatever is picked (Ctrl wins when both are down). Alt, which inverts, is read per dab.
    fn stroke_tool(&self, ctx: &egui::Context) -> Tool {
        let m = ctx.input(|i| i.modifiers);
        if m.ctrl {
            Tool::Mask
        } else if m.shift {
            Tool::Smooth
        } else {
            self.tool
        }
    }

    fn pressure(&self) -> f32 {
        let pen = self.pen.status();
        if pen.active && pen.sample.touching { self.curve.apply(pen.sample.pressure) } else { 1.0 }
    }

    /// Takes what the pen reported since last frame, each reading as the strength it presses
    /// with. Call once a frame, before anything reads `readings`.
    fn take_readings(&mut self) {
        let pen_on = self.pen.status().active;
        let curve = self.curve;
        self.readings = self.pen.take_readings().into_iter().map(|r| if pen_on && r.touching { curve.apply(r.pressure) } else { 1.0 }).collect();
    }

    fn dab_at(&mut self, rect: Rect, p: Pos2, invert: bool, pressure: f32, boost: f32) {
        let Some(centre) = self.hit(rect, p) else { return };
        let depth = self.cam.depth_of(centre);
        let radius = self.radius * self.cam.world_per_point(depth, rect.height());
        let mirror = self.mirror;
        if let Some(a) = &mut self.active {
            let strength = self.strengths[a.stroke.tool as usize] * pressure;
            // Dabs merged to keep the frame in budget press harder, so the stroke lays what it would have.
            let dab = Dab { centre, radius, strength: (strength * boost).min(1.0).max(strength), invert };
            a.stroke.dab(&mut self.mesh, dab, mirror, &mut self.dirty);
        }
    }

    fn begin_stroke(&mut self, ctx: &egui::Context, rect: Rect, p: Pos2) {
        let tool = self.stroke_tool(ctx);
        let before = std::mem::take(&mut self.spare);
        let mut stroke = Stroke::begin(tool, &self.mesh, before);
        stroke.auto_mask(self.auto, &self.mesh);
        let mut grab_depth = 0.0;
        if tool == Tool::Grab
            && let Some(centre) = self.hit(rect, p)
        {
            grab_depth = self.cam.depth_of(centre);
            let radius = self.radius * self.cam.world_per_point(grab_depth, rect.height());
            stroke.grab(&self.mesh, Dab { centre, radius, strength: 1.0, invert: false }, self.mirror);
        }
        let pressure = self.pressure();
        self.active = Some(Active { stroke, walker: Walker::new(Spot { at: p, pressure }), grab_depth });
        if tool != Tool::Grab {
            let invert = ctx.input(|i| i.modifiers.alt);
            self.dab_at(rect, p, invert, pressure, 1.0);
        }
    }

    /// Carries the stroke along every pointer position egui got this frame, not just the
    /// last, each with the pressure the pen reported for it, with dabs spaced a fraction of the
    /// brush apart along the path the pen took (see `strokepath`).
    fn continue_stroke(&mut self, ctx: &egui::Context, rect: Rect) {
        let points: Vec<Pos2> = ctx.input(|i| {
            let mut v: Vec<Pos2> = i.events.iter().filter_map(|e| if let egui::Event::PointerMoved(p) = e { Some(*p) } else { None }).collect();
            if v.is_empty()
                && let Some(p) = i.pointer.latest_pos()
            {
                v.push(p);
            }
            v
        });
        let invert = ctx.input(|i| i.modifiers.alt);
        let Some(a) = &self.active else { return };
        if a.stroke.tool == Tool::Grab {
            let Some(&p) = points.last() else { return };
            let (o, d) = self.ray(rect, p);
            // Along the ray to the depth the grab began at.
            let along = a.grab_depth / d.dot(self.cam.forward()).max(1e-4);
            let offset = o + d * along - a.stroke.grab_origin;
            let a = self.active.as_mut().unwrap();
            a.stroke.drag(&mut self.mesh, offset, &mut self.dirty);
            return;
        }
        let spacing = (self.radius * 0.15).max(1.0);
        let pressures = strokepath::pair(points.len(), &self.readings, self.pressure());
        let spots: Vec<Spot> = points.iter().zip(&pressures).map(|(&at, &pressure)| Spot { at, pressure }).collect();
        let mut dabs = Vec::new();
        let max = strokepath::dabs_in(DAB_BUDGET_MS, self.dab_ms);
        self.active.as_mut().unwrap().walker.walk(&spots, spacing, self.radius, max, &mut dabs);
        let timed = Instant::now();
        for &(spot, boost) in &dabs {
            self.dab_at(rect, spot.at, invert, spot.pressure, boost);
        }
        // What a dab costs here and now (this card, this brush size, this mesh), for next frame's budget.
        if dabs.len() >= 4 {
            self.dab_ms += (timed.elapsed().as_secs_f32() * 1000.0 / dabs.len() as f32 - self.dab_ms) * 0.3;
        }
    }

    fn end_stroke(&mut self) {
        let Some(a) = self.active.take() else { return };
        let mut before = a.stroke.before;
        if !before.verts.is_empty() {
            self.keep_step(Step { verts: std::mem::take(&mut before.verts), pos: std::mem::take(&mut before.pos), mask: std::mem::take(&mut before.mask) });
        }
        self.spare = before;
    }

    /// Adds an undo step (packed on the worker, the oldest let go when the budget is spent).
    fn keep_step(&mut self, step: Step) {
        self.history.push(step, &self.mesh);
        self.files.changed();
    }

    /// Something from the Mask menu or a shortcut.
    fn mask_ask(&mut self, ask: Ask) {
        if self.history.busy() || self.swapping() {
            return;
        }
        if ask == Ask::Clear {
            if let Some(step) = self.mask_tools.clear(&mut self.mesh, &mut self.dirty) {
                self.keep_step(step);
            }
        } else {
            self.mask_tools.begin(&self.mesh, ask);
        }
    }

    /// Asks for an undo or a redo; `history_frame` does it this frame, or when the step is ready.
    fn undo(&mut self, redo: bool) {
        if self.active.is_none() && !self.swapping() {
            self.history.request(redo);
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        self.levels_keys(ctx);
        let (undo, redo) = ctx.input_mut(|i| {
            let redo = i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z) || i.consume_key(egui::Modifiers::COMMAND, egui::Key::Y);
            (i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z), redo)
        });
        if undo {
            self.undo(false);
        }
        if redo {
            self.undo(true);
        }
        // Clear first: a key press with Shift also matches Ctrl+I as far as egui can tell.
        let (clear, invert) = ctx.input_mut(|i| (i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::I), i.consume_key(egui::Modifiers::COMMAND, egui::Key::I)));
        if invert {
            self.mask_ask(Ask::Invert);
        }
        if clear {
            self.mask_ask(Ask::Clear);
        }
        ctx.input(|i| {
            for t in Tool::ALL {
                if i.key_pressed(t.key()) && i.modifiers.is_none() {
                    self.tool = t;
                }
            }
            if i.key_pressed(egui::Key::X) && i.modifiers.is_none() {
                self.mirror = !self.mirror;
            }
            if i.key_pressed(egui::Key::M) && !i.modifiers.command {
                self.view.look = self.view.look.step(i.modifiers.shift);
            }
            if i.key_pressed(egui::Key::W) && i.modifiers.is_none() {
                self.view.wire = !self.view.wire;
            }
            if i.key_pressed(egui::Key::S) && i.modifiers.is_none() {
                self.view.silhouette = !self.view.silhouette;
            }
            if i.key_pressed(egui::Key::OpenBracket) {
                self.radius = (self.radius / 1.15).max(4.0);
            }
            if i.key_pressed(egui::Key::CloseBracket) {
                self.radius = (self.radius * 1.15).min(400.0);
            }
            if i.key_pressed(egui::Key::F3) {
                self.show_stats = !self.show_stats;
            }
            if i.key_pressed(egui::Key::F) && i.modifiers.is_none() {
                let b = self.mesh.bounds();
                self.cam.frame(b.centre(), b.radius());
            }
        });
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_centered(|ui| {
            ui.label(egui::RichText::new("Barro").font(theme::semibold(16.0)).color(pal().text));
            self.file_menu(ui);
            ui.add_space(16.0);
            for t in Tool::ALL {
                let on = self.tool == t;
                let tip = match t {
                    Tool::Smooth => format!("Smooth ({}). Hold Shift with any brush to smooth", t.key_label()),
                    Tool::Mask => format!("Mask ({}). Hold Ctrl with any brush to paint the mask; Ctrl+Alt rubs it out", t.key_label()),
                    Tool::DamStandard => format!("Dam standard ({}). Cuts a channel along the stroke with a lip either side; hold Alt for a ridge", t.key_label()),
                    Tool::Crease => format!("Crease ({}). A sharp line cut along the stroke; hold Alt to raise it", t.key_label()),
                    _ => format!("{} ({}). Hold Alt to work the other way", t.name(), t.key_label()),
                };
                let r = ui.selectable_label(on, t.name()).on_hover_text(tip);
                if r.clicked() {
                    self.tool = t;
                }
            }
            ui.add_space(16.0);
            ui.label("Size");
            ui.add(egui::Slider::new(&mut self.radius, 4.0..=400.0).logarithmic(true).show_value(false)).on_hover_text("Brush size on screen ( [ and ] )");
            ui.label("Strength");
            let own = format!("How hard {} works. Every brush keeps its own strength.", self.tool.name());
            ui.add(egui::Slider::new(&mut self.strengths[self.tool as usize], 0.0..=1.0).show_value(false)).on_hover_text(own);
            if self.tool != Tool::Smooth {
                ui.label("Smooth");
                ui.add(egui::Slider::new(&mut self.strengths[Tool::Smooth as usize], 0.0..=1.0).show_value(false)).on_hover_text("How hard Smooth works, including when you hold Shift");
            }
            ui.add_space(8.0);
            ui.toggle_value(&mut self.mirror, "Mirror X").on_hover_text("Sculpt both sides at once (X)");
            let masked = !self.mesh.mask.is_empty();
            let menu = ui.menu_button(if masked || self.mask_tools.busy() { "Masking \u{2022}" } else { "Masking" }, |ui| {
                if let Some(ask) = self.mask_tools.menu(ui, !masked) {
                    self.mask_ask(ask);
                    ui.close();
                }
            });
            menu.response.on_hover_text("Protect parts of the model from the brushes: invert, grow, blur, box and lasso");
            let auto = ui.menu_button(if self.auto.is_on() { "Auto-mask \u{2022}" } else { "Auto-mask" }, |ui| self.auto_menu(ui));
            auto.response.on_hover_text("Let each stroke protect what it shouldn't touch, without painting the mask");
            self.levels_menu(ui);
            ui.add_space(8.0);
            self.view_menu(ui);
            ui.add_space(8.0);
            self.undo_buttons(ui);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = LEVELS.iter().find(|l| l.0 == self.level).map_or("?", |l| l.1);
                let mut pick = None;
                egui::ComboBox::from_id_salt("new sphere").selected_text(if self.level == 0 { "New sphere".to_string() } else { format!("New sphere: {label}") }).show_ui(ui, |ui| {
                    for (level, name) in LEVELS {
                        if ui.selectable_label(level == self.level, format!("{name} triangles")).clicked() {
                            pick = Some(level);
                        }
                    }
                });
                if let Some(level) = pick {
                    self.replace_with(ui.ctx(), files::After::NewSphere(level));
                }
            });
        });
    }

    /// The auto-masks: the back of a surface, or only hollows, or only ridges. Cavity and peaks
    /// are one choice, since nothing is both.
    fn auto_menu(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.auto.backface, "Backface").on_hover_text("Keep the brush off clay that faces away from the surface under it: the back of an ear, the far side of cloth");
        for (curve, name, tip) in [
            (Curve::Cavity, "Cavity", "Work only in the hollows and creases"),
            (Curve::Peaks, "Peaks", "Work only on the ridges and bumps"),
        ] {
            let on = self.auto.curve == curve;
            if ui.selectable_label(on, name).on_hover_text(tip).clicked() {
                self.auto.curve = if on { Curve::Off } else { curve };
            }
        }
        ui.separator();
        if ui.add_enabled(self.auto.is_on(), egui::Button::new("All off")).clicked() {
            self.auto = Auto::default();
            ui.close();
        }
    }

    /// What's left on that changes how a stroke lands, as the pills over the view show it.
    fn pill_list(&self) -> (Vec<Pill>, Vec<Switch>) {
        let (mut pills, mut which) = (Vec::new(), Vec::new());
        if self.mirror {
            pills.push(Pill { label: "Mirror X", tip: "Every dab lands on both sides. Click to turn it off (X)" });
            which.push(Switch::Mirror);
        }
        if self.auto.backface {
            pills.push(Pill { label: "Backface", tip: "Strokes skip clay facing away from the brush. Click to turn it off" });
            which.push(Switch::Backface);
        }
        match self.auto.curve {
            Curve::Cavity => {
                pills.push(Pill { label: "Cavity", tip: "Strokes only work the hollows. Click to turn it off" });
                which.push(Switch::Curve);
            }
            Curve::Peaks => {
                pills.push(Pill { label: "Peaks", tip: "Strokes only work the ridges. Click to turn it off" });
                which.push(Switch::Curve);
            }
            Curve::Off => {}
        }
        (pills, which)
    }

    /// The look picker, with the silhouette and wireframe toggles beside it.
    fn view_menu(&mut self, ui: &mut egui::Ui) {
        egui::ComboBox::from_id_salt("look").selected_text(self.view.look.name()).show_ui(ui, |ui| {
            for look in Look::ALL {
                ui.selectable_value(&mut self.view.look, look, look.name()).on_hover_text(look.about());
            }
        }).response.on_hover_text("How the model is lit (M, Shift+M for the one before)");
        ui.toggle_value(&mut self.view.silhouette, "Silhouette").on_hover_text("The model pure black against a light ground (S)");
        ui.toggle_value(&mut self.view.wire, "Wire").on_hover_text("Triangle edges over the model; they fade out where triangles get tiny (W)");
    }

    fn viewport(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        let rect = ui.max_rect();
        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        let ctx = ui.ctx().clone();
        let hover = ctx.input(|i| i.pointer.hover_pos()).filter(|p| rect.contains(*p));

        // Start: sculpt on the model, move the view off it (so a pen alone can do both).
        let (pressed, down, space) = ctx.input(|i| (i.pointer.button_pressed(egui::PointerButton::Primary), i.pointer.button_down(egui::PointerButton::Primary), i.key_down(egui::Key::Space)));
        let started = Instant::now();
        let mods = ctx.input(|i| i.modifiers);
        // Painting the mask with a box or lasso: Ctrl and the Mask menu's pick, or Ctrl+Shift for a box from anywhere.
        let masking = mods.ctrl || self.tool == Tool::Mask;
        let selecting = masking && (self.mask_tools.pick != Pick::Brush || (mods.ctrl && mods.shift));
        if pressed && resp.hovered()
            && let Some(p) = hover
        {
            if (masking && self.mask_tools.busy()) || self.history.busy() || self.swapping() {
                // The mask is being worked on, or undo is rebuilding the model; wait for it.
            } else if selecting && !space {
                self.mask_tools.press(p, self.mask_tools.pick == Pick::Lasso && !(mods.ctrl && mods.shift));
            } else if !space && self.hit(rect, p).is_some() {
                self.begin_stroke(&ctx, rect, p);
            } else {
                self.nav = Some(if mods.shift { Nav::Pan } else if mods.ctrl { Nav::Zoom } else { Nav::Orbit });
            }
        } else if down && self.active.is_some() {
            self.continue_stroke(&ctx, rect);
        }
        if self.mask_tools.dragging() {
            if let Some(p) = ctx.input(|i| i.pointer.latest_pos()) {
                self.mask_tools.drag_to(p);
            }
            if !down {
                self.mask_tools.release(&self.mesh, &self.cam, rect, mods.alt);
            }
        }
        if !down {
            self.end_stroke();
            if self.nav.is_some() && !ctx.input(|i| i.pointer.any_down()) {
                self.nav = None;
            }
        }
        self.stats.brush_ms = started.elapsed().as_secs_f32() * 1000.0;

        // The view: right drag turns, middle drag pans, the wheel zooms, plus the primary
        // drags begun off the model.
        let delta = ctx.input(|i| i.pointer.delta());
        let pivot = self.mesh.bounds().centre();
        let depth = self.cam.depth_of(pivot);
        let nav = if resp.dragged_by(egui::PointerButton::Secondary) {
            Some(Nav::Orbit)
        } else if resp.dragged_by(egui::PointerButton::Middle) {
            Some(Nav::Pan)
        } else if down { self.nav } else { None };
        match nav {
            Some(Nav::Orbit) => self.cam.turn(delta.x, delta.y, pivot, Turning::Turntable),
            Some(Nav::Pan) => self.cam.pan(delta.x, delta.y, rect.height(), depth),
            Some(Nav::Zoom) => self.cam.zoom(-delta.y * 0.05, None),
            None => {}
        }
        if resp.hovered() {
            let scroll = ctx.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                let towards = hover.and_then(|p| self.hit(rect, p));
                self.cam.zoom(scroll / 50.0, towards);
            }
        }

        // What this frame's dabs changed: normals, bounds, then the GPU.
        let (more, step) = self.mask_tools.tick(&mut self.mesh, &mut self.dirty);
        if let Some(step) = step {
            self.keep_step(step);
        }
        if more {
            ctx.request_repaint();
        }
        let finish = Instant::now();
        self.dirty.finish(&mut self.mesh);
        // The pages that moved are the ones the next save has to copy again.
        self.files.pos_cache.note(&self.dirty.pages);
        self.files.mask_cache.note(&self.dirty.pages);
        self.stats.finish_ms = finish.elapsed().as_secs_f32() * 1000.0;

        let ppp = ctx.pixels_per_point();
        let size = [(rect.width() * ppp).round() as u32, (rect.height() * ppp).round() as u32];
        if let (Some(rs), Some(r)) = (frame.wgpu_render_state(), self.renderer.as_mut()) {
            if std::mem::take(&mut self.mesh_new) {
                if std::mem::take(&mut self.stream_new) && r.has_mesh() {
                    r.begin_stream(&rs.device, &self.mesh);
                } else {
                    r.set_mesh(&rs.device, &rs.queue, &self.mesh);
                }
                self.dirty = Dirty::default();
                self.drawn = None;
            }
            if r.streaming() {
                // A new level or an undone remesh comes over a slice a frame; the old one stays on screen until it's whole.
                if r.pump_stream(&rs.queue, &self.mesh, crate::renderer::STREAM_BYTES) {
                    self.drawn = None;
                } else {
                    ctx.request_repaint();
                }
                self.stats.upload_bytes = r.last_upload;
            } else if !self.dirty.pages.is_empty() {
                r.upload_pages(&rs.queue, &self.mesh, &self.dirty.pages);
                self.stats.upload_bytes = r.last_upload;
                self.drawn = None;
            }
            self.dirty.begin(self.mesh.pos.len());
            let aspect = rect.width() / rect.height().max(1.0);
            let view = self.cam.view();
            let globals = Globals::new(self.cam.projection(aspect) * view, view, [0.50, 0.40, 0.33], 0.8, &self.view);
            let bg = egui::Rgba::from(if self.view.silhouette { Color32::from_gray(SILHOUETTE_GROUND) } else { pal().viewport });
            let same = self.drawn.as_ref().is_some_and(|(s, g)| *s == size && g.as_slice() == bytemuck::bytes_of(&globals));
            let id = if same {
                r.texture_id()
            } else {
                self.drawn = Some((size, bytemuck::bytes_of(&globals).to_vec()));
                let id = r.render(rs, size, &globals, [bg.r() as f64, bg.g() as f64, bg.b() as f64], self.view.wire);
                self.stats.draw_ms = r.last_draw_ms;
                self.stats.draw_gpu_ms = r.last_gpu_ms;
                Some(id)
            };
            if let Some(id) = id {
                ui.painter().image(id, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            }
        }

        // The brush ring, where it would land.
        if let Some(p) = hover
            && self.nav.is_none()
            && !self.mask_tools.dragging()
            && (self.active.is_some() || self.hit(rect, p).is_some())
        {
            let col = match self.stroke_tool(&ctx) {
                Tool::Smooth => pal().text_2,
                Tool::Mask => pal().text,
                _ => pal().accent,
            };
            ui.painter().circle_stroke(p, self.radius, Line::new(1.5, col));
            if self.mirror {
                // Where the mirrored dab lands, if the model is under it.
                if let Some(h) = self.hit(rect, p) {
                    let m = Vec3::new(-h.x, h.y, h.z);
                    let aspect = rect.width() / rect.height().max(1.0);
                    let clip = self.cam.projection(aspect) * self.cam.view() * m.extend(1.0);
                    if clip.w > 0.0 {
                        let ndc = clip.truncate() / clip.w;
                        let s = Pos2::new(rect.min.x + (ndc.x + 1.0) * 0.5 * rect.width(), rect.min.y + (1.0 - ndc.y) * 0.5 * rect.height());
                        ui.painter().circle_stroke(s, self.radius, Line::new(1.0, pal().accent.gamma_multiply(0.45)));
                    }
                }
            }
        }

        self.mask_tools.paint(ui.painter(), mods.alt);

        // The pills, over everything else in the view. A click on one lands on it and not on the model beneath, which egui settles from the last frame's layout.
        let (pills, which) = self.pill_list();
        let shown = crate::pills::show(ui, rect.left_top() + Vec2::new(14.0, 12.0), &pills);
        match shown.clicked.map(|i| which[i]) {
            Some(Switch::Mirror) => self.mirror = false,
            Some(Switch::Backface) => self.auto.backface = false,
            Some(Switch::Curve) => self.auto.curve = Curve::Off,
            None => {}
        }

        // The chords, always in view, the held ones lit.
        let held = ctx.input(|i| i.modifiers);
        let mut at = rect.right_bottom() + Vec2::new(-14.0, -12.0);
        for (name, what, on) in [("Shift", "smooth", held.shift), ("Ctrl", "mask", held.ctrl), ("Alt", "invert", held.alt)] {
            let col = if on { pal().accent } else { pal().text_3 };
            let r = ui.painter().text(at, egui::Align2::RIGHT_BOTTOM, format!("{name} {what}"), theme::mono(11.0), col);
            at.x = r.min.x - 14.0;
        }

        if self.show_stats {
            let now = Instant::now();
            if let Some(last) = self.stats.last_frame {
                self.stats.frame_ms = self.stats.frame_ms * 0.9 + (now - last).as_secs_f32() * 1000.0 * 0.1;
            }
            self.stats.last_frame = Some(now);
            let text = format!(
                "{} triangles · frame {:.1} ms · brush {:.2} ms · normals {:.2} ms · sent {:.0} KB · {}",
                group(self.mesh.tris.len()),
                self.stats.frame_ms,
                self.stats.brush_ms,
                self.stats.finish_ms,
                self.stats.upload_bytes as f32 / 1024.0,
                self.undo_line()
            );
            ui.painter().text(rect.left_bottom() + Vec2::new(14.0, -12.0), egui::Align2::LEFT_BOTTOM, text, theme::mono(11.0), pal().text_3);
        }
    }
}

fn group(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl eframe::App for BarroApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        pal().ground.to_normalized_gamma_f32()
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        if let Some(bench) = &mut self.bench {
            raw.events.append(&mut bench.events);
            for r in bench.pen.drain(..) {
                self.pen.push_reading(r);
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let frame_start = Instant::now();
        self.pen.attach_window(&*frame);
        self.pen.pump();
        let ctx = ui.ctx().clone();
        self.pen.feed_touches(&ctx);
        self.stats.undo_ms = 0.0;
        self.take_readings();
        self.shortcuts(&ctx);
        self.history_frame(&ctx);
        self.levels_frame(&ctx);
        self.levels_ui(&ctx);
        let saving = Instant::now();
        self.files_frame(&ctx);
        self.stats.save_ms = saving.elapsed().as_secs_f32() * 1000.0;
        self.update_frame(&ctx);

        egui::Panel::top("top_bar")
            .exact_size(52.0)
            .resizable(false)
            .frame(egui::Frame::new().fill(pal().topbar).inner_margin(Margin::symmetric(16, 0)))
            .show(ui, |ui| self.top_bar(ui));
        let rect = egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(pal().viewport))
            .show(ui, |ui| {
                self.viewport(ui, frame);
                ui.max_rect()
            })
            .inner;

        self.stats.work_ms = frame_start.elapsed().as_secs_f32() * 1000.0;
        self.bench_step(&ctx, rect);
        // Idle costs nothing: nothing here asks for another frame unless the bench runs, so
        // egui draws only when there's input.
    }
}
