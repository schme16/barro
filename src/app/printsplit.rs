//! The window's side of **Split to fit** (`splitfit.rs` is the work): the panel (a printer from the list or a build volume of your own, what
//! the cuts keep away from, whether the parts are numbered), the plan made on a worker and shown on the model before anything is cut (each
//! part tinted, its number on it, the cut planes drawn), and the split itself, one undo step, the parts becoming objects.
//!
//! The connectors come from the **Cut and key** panel (shape, size, depth, clearance and magnets), so a split to fit is keyed the same way a
//! single split is. `printbase.rs`'s window side is `printbases.rs`.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use egui::{Align2, Color32, Context, Pos2, Rect, RichText, Stroke};
use glam::Vec3;

use super::BarroApp;
use super::printfix::{FixOut, Given};
use crate::cutparts::Part;
use crate::printlabel::LabelOptions;
use crate::remesh::{Ctl, Stop};
use crate::splitfit::{self, Exec, FitOptions, LabelSpec, Model, Plan};
use crate::theme::{self, pal};

/// Printers and their build volumes: name, then width (x), depth (z) and height (y) in millimetres.
pub const PRESETS: &[(&str, [f32; 3])] = &[
    ("Prusa MINI+ (FDM)", [180.0, 180.0, 180.0]),
    ("Ender 3 (FDM)", [220.0, 220.0, 250.0]),
    ("Creality K1 (FDM)", [220.0, 220.0, 250.0]),
    ("Prusa MK4 (FDM)", [250.0, 210.0, 220.0]),
    ("Bambu X1 / P1 / A1 (FDM)", [256.0, 256.0, 256.0]),
    ("Voron 2.4, 350 (FDM)", [350.0, 350.0, 330.0]),
    ("Anycubic Photon Mono 4K (resin)", [134.0, 80.0, 165.0]),
    ("Elegoo Mars 3 (resin)", [143.0, 90.0, 175.0]),
    ("Phrozen Sonic Mini 8K (resin)", [165.0, 72.0, 180.0]),
    ("Formlabs Form 3 (resin)", [145.0, 145.0, 185.0]),
    ("Elegoo Saturn 3 (resin)", [219.0, 123.0, 250.0]),
    ("Anycubic Photon Mono M5s (resin)", [218.0, 123.0, 200.0]),
];

/// A plan that has been made, with what it was made for.
struct Shown {
    plan: Arc<Plan>,
    tris: Arc<Vec<[u32; 3]>>,
    /// What the settings were, so a change is noticed.
    key: String,
    /// Whether the clay carries its tint.
    tinted: bool,
}

type PlanResult = Result<(Plan, Vec<u8>, Arc<Vec<[u32; 3]>>, f32), String>;

pub struct SplitFit {
    pub open: bool,
    /// An index into `PRESETS`, or `PRESETS.len()` for the volume typed in.
    preset: usize,
    custom_mm: [f32; 3],
    turn: bool,
    avoid_thin: bool,
    thin_mm: f32,
    avoid_borders: bool,
    small_cuts: bool,
    labels: bool,
    prefix: String,
    of_total: bool,
    raised: bool,
    depth_mm: f32,
    /// The parts are moved a little apart from each other when the split is done, so the kit is easy to see.
    spread: bool,
    job: Option<(Receiver<PlanResult>, Arc<std::sync::atomic::AtomicBool>, String)>,
    shown: Option<Shown>,
    /// For the captures: plan after this many frames, and split once the plan is in.
    auto_plan: Option<u32>,
    auto_go: bool,
    /// How many objects the last split made (so the parts can be spread).
    pub(super) spread_next: bool,
    last_ms: Option<(f32, f32)>,
}

impl Default for SplitFit {
    fn default() -> SplitFit {
        SplitFit {
            open: false,
            preset: 1,
            custom_mm: [120.0, 120.0, 150.0],
            turn: false,
            avoid_thin: true,
            thin_mm: 2.0,
            avoid_borders: true,
            small_cuts: true,
            labels: true,
            prefix: String::new(),
            of_total: false,
            raised: false,
            depth_mm: 0.5,
            spread: true,
            job: None,
            shown: None,
            auto_plan: None,
            auto_go: false,
            spread_next: false,
            last_ms: None,
        }
    }
}

impl SplitFit {
    /// `BARRO_PRINTFIT=120x120x150+turn+raised+plan+go`: opens the panel with those settings, for the captures. A volume is width x depth x height in
    /// millimetres; `plan` makes the plan once the model is in, and `go` splits when it is.
    pub fn from_env() -> SplitFit {
        let mut f = SplitFit::default();
        let Ok(v) = std::env::var("BARRO_PRINTFIT") else { return f };
        f.open = true;
        for word in v.split('+') {
            let dims: Vec<f32> = word.split('x').filter_map(|n| n.parse().ok()).collect();
            if dims.len() == 3 && word.contains('x') {
                f.custom_mm = [dims[0], dims[1], dims[2]];
                f.preset = PRESETS.len();
                continue;
            }
            match word {
                "turn" => f.turn = true,
                "raised" => f.raised = true,
                "nolabels" => f.labels = false,
                "nothin" => f.avoid_thin = false,
                "noborders" => f.avoid_borders = false,
                "nosmall" => f.small_cuts = false,
                "nospread" => f.spread = false,
                "plan" => f.auto_plan = Some(40),
                "go" => f.auto_go = true,
                _ => {}
            }
        }
        f
    }

    /// Whether the clay is showing the plan's tint (the print check's tint is left alone then).
    pub fn tinting(&self) -> bool {
        self.shown.as_ref().is_some_and(|s| s.tinted)
    }

    fn volume_mm(&self) -> [f32; 3] {
        PRESETS.get(self.preset).map_or(self.custom_mm, |p| p.1)
    }

    /// What the plan's settings come to, for noticing that they changed.
    fn key(&self, mm: f32, keys: &str) -> String {
        format!("{:?} {mm} {} {} {} {} {} {} {keys}", self.volume_mm(), self.turn, self.avoid_thin, self.thin_mm, self.avoid_borders, self.small_cuts, self.labels)
    }
}

fn colour(slot: usize) -> Color32 {
    let c = crate::faceset::colour_of(slot as u16);
    Color32::from_rgb(c[0], c[1], c[2])
}

impl BarroApp {
    /// What the plan is made with, in the model's units (`mm` is a unit's worth of millimetres).
    fn fit_options(&self, mm: f32) -> FitOptions {
        let f = &self.splitfit;
        let [w, d, h] = f.volume_mm();
        let (key, peg_mm) = self.printcut.fit_keys(mm);
        let radius = key.as_ref().map_or(2.0, |k| k.radius * mm);
        FitOptions {
            volume: Vec3::new(w, h, d) / mm,
            turn: f.turn,
            peg: peg_mm / mm,
            min_len: if key.is_some() { std::f32::consts::TAU * (radius * 1.6) / mm } else { 0.0 },
            thin: f.thin_mm / mm,
            avoid_thin: f.avoid_thin,
            avoid_borders: f.avoid_borders,
            small_cuts: f.small_cuts,
            resolution: 0.5 / mm,
            margin: 2.5 / mm,
            max_parts: 64,
        }
    }

    fn fit_exec(&self, mm: f32) -> Exec {
        let f = &self.splitfit;
        let (key, _) = self.printcut.fit_keys(mm);
        let label = f.labels.then(|| LabelSpec { opts: LabelOptions::in_mm(mm, f.raised, f.depth_mm), prefix: f.prefix.clone(), of_total: f.of_total });
        Exec { key, label }
    }

    /// Takes the plan off the clay and forgets it.
    pub(super) fn splitfit_clear(&mut self) {
        if let Some(j) = self.splitfit.job.take() {
            j.1.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(s) = self.splitfit.shown.take() {
            if s.tinted {
                self.check_untint();
            }
        }
    }

    fn splitfit_start(&mut self, ctx: &Context) {
        if let Err(why) = self.can_fix() {
            self.files.say(why);
            return;
        }
        self.splitfit_clear();
        let mm = self.mm_per_unit();
        let o = self.fit_options(mm);
        let key = self.splitfit.key(mm, &self.printcut.fit_summary());
        let snap = self.snapshot_active();
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (c2, ctx2) = (cancel.clone(), ctx.clone());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                super::levels::pool().install(|| -> PlanResult {
                    let t = std::time::Instant::now();
                    let scene = snap.into_scene();
                    let thick = if o.avoid_thin {
                        crate::printcheck::wall_thickness(&scene.pos, &scene.tris, o.thin * 1.5, &|| c2.load(std::sync::atomic::Ordering::Relaxed)).ok_or_else(|| "it was stopped".to_string())?
                    } else {
                        Vec::new()
                    };
                    let plan = splitfit::plan(&Model { pos: &scene.pos, tris: &scene.tris, sets: &scene.sets, thick: &thick }, &o, &Ctl { say: &|_| {}, cancel: &c2 }).map_err(|e| match e {
                        Stop::Failed(why) => why,
                        _ => "it was stopped".to_string(),
                    })?;
                    // A number a point for the card: the part it is in (nothing when the model fits whole).
                    let tint: Vec<u8> = if plan.parts.len() > 1 { scene.pos.iter().map(|p| plan.parts[plan.part_at(*p)].number.min(255) as u8).collect() } else { Vec::new() };
                    Ok((plan, tint, scene.tris.clone(), t.elapsed().as_secs_f32() * 1000.0))
                })
            }));
            let _ = tx.send(done.unwrap_or_else(|_| Err("something went wrong inside Barro while planning".to_string())));
            ctx2.request_repaint();
        });
        // The settings the plan answers to go with the job, to compare with.
        self.splitfit.job = Some((rx, cancel, key));
        self.splitfit.shown = None;
        self.splitfit.last_ms = None;
    }

    /// Once a frame: takes a finished plan, drops one the model has moved on from, and runs the captures' steps.
    pub(super) fn splitfit_frame(&mut self, ctx: &Context) {
        if let Some((rx, _, _)) = &self.splitfit.job {
            match rx.try_recv() {
                Err(TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
                Err(TryRecvError::Disconnected) => self.splitfit.job = None,
                Ok(result) => {
                    let key = self.splitfit.job.take().map(|j| j.2).unwrap_or_default();
                    match result {
                        Err(why) => self.files.say(format!("Couldn't plan the cuts: {why}")),
                        Ok((plan, tint, tris, ms)) => {
                            let tinted = !tint.is_empty();
                            if tinted {
                                self.mesh.heat = Some(Arc::new(tint));
                                self.restream();
                            }
                            let n = plan.parts.len();
                            self.splitfit.last_ms = Some((plan.ms, ms));
                            self.splitfit.shown = Some(Shown { plan: Arc::new(plan), tris, key, tinted });
                            self.files.say(if n == 1 { "It fits as it is: no cuts needed".to_string() } else { format!("Planned {n} parts") });
                        }
                    }
                }
            }
        }
        // A model that isn't the one the plan was made on has no plan.
        if let Some(s) = &self.splitfit.shown {
            if !Arc::ptr_eq(&s.tris, &self.mesh.tris) && self.splitfit.job.is_none() && !self.fixes.busy() {
                self.splitfit_clear();
            }
        }
        if let Some(n) = self.splitfit.auto_plan {
            if n > 0 {
                self.splitfit.auto_plan = Some(n - 1);
                ctx.request_repaint();
            } else if self.can_fix().is_ok() && !self.mesh_new {
                self.splitfit.auto_plan = None;
                self.splitfit_start(ctx);
            }
        }
        if self.splitfit.auto_go && self.splitfit.auto_plan.is_none() && self.splitfit.job.is_none() && self.splitfit.shown.is_some() && self.can_fix().is_ok() && !self.mesh_new {
            self.splitfit.auto_go = false;
            self.painting_choose_for_bench();
            self.splitfit_split(ctx);
        }
        self.splitfit_panel(ctx);
    }

    pub(super) fn splitfit_split(&mut self, ctx: &Context) {
        let Some(s) = &self.splitfit.shown else { return };
        if s.plan.parts.len() < 2 || self.can_fix().is_err() {
            return;
        }
        // A painted model asks first: every part is baked its own painting from the old one (`skincarry::bake_piece`), or the painting goes.
        if self.painting_ask(super::skinwork::Pending::SplitFit) {
            return;
        }
        let keep = self.painting_kept();
        let Some(s) = &self.splitfit.shown else { return };
        let plan = s.plan.clone();
        let mm = self.mm_per_unit();
        let o = self.fit_options(mm);
        let ex = self.fit_exec(mm);
        let (volume, turn) = (o.volume, o.turn);
        self.splitfit.spread_next = self.splitfit.spread;
        let parts = plan.parts.len();
        self.fix_start_painted(
            ctx,
            "Split to fit the printer",
            "part",
            Box::new(move |g: &Given<'_>, ctl: &Ctl<'_>| {
                let s = g.scene;
                let part = Part { pos: s.pos.to_vec(), tris: s.tris.to_vec(), mask: g.mask.to_vec(), hidden: s.hidden.to_vec(), sets: s.sets.to_vec() };
                let done = splitfit::execute(part, &plan, volume, turn, &ex, ctl)?;
                let r = done.report;
                let mut it = done.parts.into_iter();
                let main = it.next().ok_or_else(|| Stop::Failed("the cuts left nothing".to_string()))?;
                let mut extras: Vec<(String, Part)> = it.enumerate().map(|(i, p)| (format!("part {}", i + 2), p)).collect();
                if let Some(d) = done.dowels {
                    extras.push(("dowels".to_string(), d));
                }
                let mut say = format!("Split into {parts} parts with {} cuts", r.cuts);
                if r.pegs > 0 {
                    say += &format!(", {} connectors", r.pegs);
                }
                if r.dowels > 0 {
                    say += &format!(" ({} dowels)", r.dowels);
                }
                if r.labelled > 0 {
                    say += &format!(", {} labelled", r.labelled);
                }
                if r.unlabelled > 0 {
                    say += &format!(", {} with no room for a label", r.unlabelled);
                }
                if r.unkeyed > 0 {
                    say += &format!(", {} cuts with no connector", r.unkeyed);
                }
                if r.over > 0 {
                    say += &format!(". {} parts came out over the volume", r.over);
                }
                Ok(FixOut { main, piece: None, extras, say })
            }),
            keep,
        );
    }

    fn splitfit_panel(&mut self, ctx: &Context) {
        if !self.splitfit.open {
            return;
        }
        let p = pal();
        let mm = self.mm_per_unit();
        let unit = self.print.unit;
        let can = self.can_fix().is_ok();
        let planning = self.splitfit.job.is_some();
        let now_key = self.splitfit.key(mm, &self.printcut.fit_summary());
        let (mut open, mut plan, mut split, mut clear, mut connectors) = (true, false, false, false, false);
        let summary = self.printcut.fit_summary();
        let tall = (ctx.content_rect().height() - 330.0).max(240.0);
        egui::Window::new("Split to fit").open(&mut open).collapsible(false).resizable(false).vscroll(true).max_height(tall).anchor(Align2::RIGHT_TOP, [-crate::layout::right_in(ctx) + if self.printcut.open { -372.0 } else { -16.0 }, 64.0]).show(ctx, |ui| {
            ui.set_min_width(340.0);
            let f = &mut self.splitfit;
            ui.label(RichText::new("Give your printer's build volume and Barro cuts the model into parts that each fit it, keyed so they go back together.").color(p.text_2));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("Printer");
                let name = PRESETS.get(f.preset).map_or("Your own size".to_string(), |p| p.0.to_string());
                egui::ComboBox::from_id_salt("fit printer").selected_text(name).width(230.0).show_ui(ui, |ui| {
                    for (i, (n, v)) in PRESETS.iter().enumerate() {
                        ui.selectable_value(&mut f.preset, i, format!("{n}  {} x {} x {}", v[0], v[1], v[2]));
                    }
                    ui.selectable_value(&mut f.preset, PRESETS.len(), "Your own size");
                });
            });
            ui.horizontal(|ui| {
                ui.label("Volume");
                let mut v = f.volume_mm();
                let k = unit.mm();
                let before = v;
                for (i, name) in ["W", "D", "H"].iter().enumerate() {
                    ui.label(*name);
                    let mut x = v[i] / k;
                    let speed = (if k > 1.0 { 0.1 } else { 1.0 }) as f64;
                    if ui.add(egui::DragValue::new(&mut x).range(1.0 / k as f64..=2000.0 / k as f64).speed(speed)).on_hover_text("Width (across), depth (front to back) and height of what the printer can print").changed() {
                        v[i] = x * k;
                    }
                }
                ui.label(RichText::new(unit.short()).color(p.text_2));
                if v != before {
                    f.custom_mm = v;
                    f.preset = PRESETS.len();
                }
            });
            ui.checkbox(&mut f.turn, "Parts may be printed turned").on_hover_text("Off, a part must fit with its width across, its height up and its depth front to back, as it stands. On, its longest side may go along the printer's longest, and so on");
            ui.separator();
            ui.label(RichText::new("Keep the cuts away from").color(p.text_2));
            ui.horizontal(|ui| {
                ui.checkbox(&mut f.avoid_thin, "Thin parts").on_hover_text("A cut across a thin wrist or a sword blade leaves a face too small to key. The wall thickness is the print check's");
                ui.add_enabled(f.avoid_thin, egui::DragValue::new(&mut f.thin_mm).range(0.3..=20.0).speed(0.05).suffix(" mm")).on_hover_text("Walls thinner than this are thin");
            });
            ui.checkbox(&mut f.avoid_borders, "The borders of face sets").on_hover_text("Where the head ends and the neck starts, or round a painted face: a cut near there goes through the detail");
            ui.checkbox(&mut f.small_cuts, "Big cut faces").on_hover_text("Prefer the narrow places, a neck or a waist, where the seam is small");
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Connectors: {summary}")).color(p.text_2));
                if ui.small_button("Change\u{2026}").on_hover_text("Open Cut and key: shape, size, depth, clearance, dowels and magnets are set there").clicked() {
                    connectors = true;
                }
            });
            ui.checkbox(&mut f.labels, "Number the parts").on_hover_text("Each part gets its number sunk into its cut face, as big as the face has room for, so a kit goes together the right way");
            ui.add_enabled_ui(f.labels, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Text");
                    ui.add(egui::TextEdit::singleline(&mut f.prefix).desired_width(60.0).hint_text("before"));
                    ui.checkbox(&mut f.of_total, "3/7").on_hover_text("The part's number and how many there are");
                });
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut f.raised, false, "Sunk in");
                    ui.selectable_value(&mut f.raised, true, "Raised");
                    ui.add(egui::DragValue::new(&mut f.depth_mm).range(0.2..=2.0).speed(0.02).suffix(" mm"));
                });
            });
            ui.checkbox(&mut f.spread, "Spread the parts apart after").on_hover_text("The parts become objects; this moves each a little away from the middle so the kit is easy to see. One undo step either way");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(can && !planning, egui::Button::new(if planning { "Planning\u{2026}" } else { "Plan the cuts" })).on_hover_text("Shows the parts on the model, tinted, with their numbers and the cut planes. Nothing is cut yet").clicked() {
                    plan = true;
                }
                if ui.add_enabled(f.shown.is_some() || planning, egui::Button::new("Clear")).clicked() {
                    clear = true;
                }
            });
            if let Some(s) = &f.shown {
                let stale = s.key != now_key;
                let n = s.plan.parts.len();
                ui.add_space(4.0);
                if n == 1 {
                    ui.label(RichText::new("It fits as it is: no cuts needed.").color(p.text));
                } else {
                    ui.label(RichText::new(format!("{n} parts, {} cuts", s.plan.cuts.len())).font(theme::medium(13.0)).color(p.text));
                    for c in &s.plan.cuts {
                        let thin = if c.thin > 0.05 { format!(", {:.0}% thin", c.thin * 100.0) } else { String::new() };
                        let border = if c.border > 0.05 { format!(", {:.0}% near a set's border", c.border * 100.0) } else { String::new() };
                        let len = if c.len > 0.0 { format!("outline {:.0} mm", c.len * mm) } else { "between two bodies".to_string() };
                        ui.label(RichText::new(format!("{} at {:.1} mm: {len}{thin}{border}", ["Across", "Height", "Depth"][c.axis], c.at * mm)).font(theme::mono(11.5)).color(p.text_2));
                    }
                    if let Some((plan_ms, total)) = f.last_ms {
                        ui.label(RichText::new(format!("planned in {plan_ms:.0} ms ({total:.0} ms with the walls)")).font(theme::mono(11.0)).color(p.text_2));
                    }
                }
                if stale {
                    ui.label(RichText::new("The settings have changed: plan again before splitting.").color(p.accent));
                }
                ui.add_enabled_ui(n > 1 && !stale && can, |ui| {
                    if ui.button(format!("Split into {n} parts")).on_hover_text("One undo step. Part 1 stays the object in hand; the others become new objects").clicked() {
                        split = true;
                    }
                });
            }
        });
        if !open {
            self.splitfit.open = false;
            self.splitfit_clear();
        }
        if connectors {
            self.printcut.open = true;
            self.printcut.hollow_open = false;
        }
        if clear {
            self.splitfit_clear();
        }
        if plan {
            self.splitfit_start(ctx);
        }
        if split {
            self.splitfit_split(ctx);
        }
    }

    /// After a split to fit: moves each part a little away from the middle of the kit (`parts` are object ids with the middle of each, in the object's
    /// own space; the object in hand is the first, by its own transform). The part in hand stays where it is and the others spread from it as
    /// they would from the middle, so the split stays one undo step: the parts it made come and go with it, and the one in hand was never moved.
    pub(super) fn splitfit_spread(&mut self, parts: &[(Option<u64>, Vec3)]) {
        if parts.len() < 2 {
            return;
        }
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for (_, c) in parts {
            lo = lo.min(*c);
            hi = hi.max(*c);
        }
        let middle = (lo + hi) * 0.5;
        let mine = parts.iter().find(|(id, _)| id.is_none()).map_or(Vec3::ZERO, |(_, c)| (*c - middle) * 0.5);
        for (id, c) in parts {
            let Some(id) = id else { continue };
            let by = self.object.transform_vector3((*c - middle) * 0.5 - mine);
            if let Some(o) = self.objs.list.iter_mut().find(|o| o.id == *id) {
                o.transform = glam::Affine3A::from_translation(by) * o.transform;
            }
        }
        self.drawn = None;
    }

    /// The plan drawn over the view: each cut as a sheet across the region it cuts, and each part's number at its middle.
    pub(super) fn splitfit_paint(&self, painter: &egui::Painter, rect: Rect) {
        let Some(s) = &self.splitfit.shown else { return };
        if s.plan.parts.len() < 2 {
            return;
        }
        let aspect = rect.width() / rect.height().max(1.0);
        let vp = self.cam.projection(aspect) * self.cam.view();
        let to_world = |p: Vec3| self.object.transform_point3(p);
        let project = |w: Vec3| -> Option<Pos2> {
            let c = vp * glam::Vec4::new(w.x, w.y, w.z, 1.0);
            (c.w > 1e-6).then(|| Pos2::new(rect.min.x + (c.x / c.w * 0.5 + 0.5) * rect.width(), rect.min.y + (0.5 - c.y / c.w * 0.5) * rect.height()))
        };
        let a = pal().accent;
        for c in &s.plan.cuts {
            let (lo, hi) = (c.region.lo, c.region.hi);
            let pad = (hi - lo) * 0.04;
            let (p, q) = ((c.axis + 1) % 3, (c.axis + 2) % 3);
            let corner = |i: f32, j: f32| {
                let mut v = Vec3::ZERO;
                v[c.axis] = c.at;
                v[p] = if i < 0.5 { lo[p] - pad[p] } else { hi[p] + pad[p] };
                v[q] = if j < 0.5 { lo[q] - pad[q] } else { hi[q] + pad[q] };
                to_world(v)
            };
            let quad: Vec<Pos2> = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)].iter().filter_map(|&(i, j)| project(corner(i, j))).collect();
            if quad.len() == 4 {
                painter.add(egui::Shape::convex_polygon(quad, Color32::from_rgba_unmultiplied(a.r(), a.g(), a.b(), 34), Stroke::new(1.5, a)));
            }
        }
        for part in &s.plan.parts {
            let centre = (part.bounds.lo + part.bounds.hi) * 0.5;
            if let Some(at) = project(to_world(centre)) {
                let col = colour(part.number);
                painter.circle(at, 11.0, Color32::from_black_alpha(190), Stroke::new(2.0, col));
                painter.text(at, Align2::CENTER_CENTER, part.number.to_string(), theme::medium(13.0), Color32::WHITE);
            }
        }
    }
}
