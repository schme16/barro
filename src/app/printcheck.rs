//! The window's side of print checks (`printcheck.rs` is the checking): the **Print check** panel with a row for each kind of trouble (a count,
//! a swatch, whether it shows on the model, and **Show me** stepping from one to the next), the worker that does the checking on a copy of the
//! model, the tint it paints on the clay (a number a point that the card turns to a colour, `check_tint` in `clay.wgsl`, so showing or hiding a
//! kind costs nothing), the ring that marks the place you are stepped to, and the fixes that are safe to offer: close small holes, thicken what
//! is thin, mask what is thin, and a remesh for what only a remesh mends.
//!
//! Nothing here runs in the sculpting loop: a check is a button, and what it found says how old it is once the model changes.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use egui::{Align2, Color32, Context, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use glam::{Vec3, Vec4};

use super::BarroApp;
use super::levels::pool;
use super::printfix::{FixOut, Given};
use crate::cutparts::Part;
use crate::io::Progress;
use crate::mesh::Adjacency;
use crate::printcheck::{self, Place, Report, Settings};
use crate::remesh::Stop;
use crate::theme::{self, pal};

/// The kinds of trouble, in the order the panel lists them (and the bit each is in `Globals::with_checks`).
const KINDS: [Kind; 5] = [Kind::Walls, Kind::Holes, Kind::NonManifold, Kind::Flipped, Kind::Crossings];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Walls,
    Holes,
    NonManifold,
    Flipped,
    Crossings,
}

impl Kind {
    fn bit(self) -> u32 {
        1 << self as u32
    }

    fn name(self) -> &'static str {
        match self {
            Kind::Walls => "Thin walls",
            Kind::Holes => "Holes",
            Kind::NonManifold => "Non-manifold",
            Kind::Flipped => "Flipped faces",
            Kind::Crossings => "Self-crossing",
        }
    }

    fn about(self) -> &'static str {
        match self {
            Kind::Walls => "Where the wall is thinner than the limit: heat from yellow (just under) to red (paper thin). Measured inward along the normal from every point",
            Kind::Holes => "Edges that only one triangle uses: the rim of a hole, or a loose flap. A printer can't tell inside from outside there",
            Kind::NonManifold => "Edges three or more triangles share, and points where two surfaces meet at no more than a point: no solid has these",
            Kind::Flipped => "Triangles that disagree with their neighbours about which side is out, and closed parts wound inside out",
            Kind::Crossings => "Triangles that pass through other triangles they don't share a point with: two parts pushed into one another, or a fold",
        }
    }

    /// The slot the tint uses for the swatch.
    fn slot(self) -> u8 {
        match self {
            Kind::Walls => 150,
            Kind::Holes => printcheck::SLOT_HOLE,
            Kind::NonManifold => printcheck::SLOT_NONMANIFOLD,
            Kind::Flipped => printcheck::SLOT_FLIPPED,
            Kind::Crossings => printcheck::SLOT_CROSSING,
        }
    }
}

/// What a finished check brings back.
struct Done {
    report: Arc<Report>,
    tint: Arc<Vec<u8>>,
    places: [Vec<Place>; 5],
    counts: [usize; 5],
    /// The same model it was made from, to tell when it isn't.
    tris: Arc<Vec<[u32; 3]>>,
    edits: u64,
    thin: f32,
    to_mm: f32,
    ms: f32,
}

struct Job {
    progress: Progress,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Result<Done, Stop>>,
    /// A fresh look at what is already known (the limit moved), not a whole check.
    retint: bool,
}

pub struct Check {
    pub open: bool,
    /// The thinnest wall that's all right, in millimetres.
    pub thin_mm: f32,
    /// Holes up to this wide are closed by the fix.
    close_mm: f32,
    shown: u32,
    job: Option<Job>,
    done: Option<Done>,
    /// The place stepped to: which kind and which one.
    step: Option<(Kind, usize)>,
    /// Moving the slider asks for a new look once it is let go.
    retint_wanted: bool,
    only_masked: bool,
    /// Step to the first of this kind when the check lands (the captures).
    want_step: Option<Kind>,
    /// Do this fix once the check has been up this many frames (the captures).
    want_fix: Option<(Fix, u32)>,
    /// The last check's numbers, for the bench.
    pub last_ms: Option<f32>,
}

impl Default for Check {
    fn default() -> Check {
        Check { open: false, thin_mm: 1.0, close_mm: 20.0, shown: 31, job: None, done: None, step: None, retint_wanted: false, only_masked: false, want_step: None, want_fix: None, last_ms: None }
    }
}

impl Check {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// `BARRO_CHECK=thin2` opens the panel with that limit (in mm), for the captures and the bench.
    pub fn from_env() -> Check {
        let mut c = Check::default();
        if let Ok(v) = std::env::var("BARRO_CHECK") {
            c.open = true;
            for word in v.split('+') {
                if let Some(n) = word.strip_prefix("thin").and_then(|n| n.parse::<f32>().ok()) {
                    c.thin_mm = n;
                }
                let kind = |w: &str| KINDS.into_iter().find(|k| format!("{k:?}").to_lowercase() == w);
                if let Some(f) = word.strip_prefix("fix=") {
                    let fix = match f {
                        "close" => Some(Fix::Close),
                        "thicken" => Some(Fix::Thicken),
                        "mask" => Some(Fix::MaskThin),
                        _ => None,
                    };
                    c.want_fix = fix.map(|f| (f, 240));
                }
                if let Some(k) = word.strip_prefix("only=").and_then(kind) {
                    c.shown = k.bit();
                    c.want_step = Some(k);
                }
            }
        }
        c
    }

    /// Whether a run of the check is wanted as soon as the window is up (the captures).
    pub fn wants_run(&self) -> bool {
        self.open && std::env::var_os("BARRO_CHECK").is_some() && self.done.is_none() && self.job.is_none()
    }

    fn count_of(&self, k: Kind) -> usize {
        self.done.as_ref().map_or(0, |d| d.counts[k as usize])
    }

    /// The place the view is stepped to, with where it is in the object's own space.
    fn marker(&self) -> Option<&Place> {
        let (k, i) = self.step?;
        self.done.as_ref()?.places[k as usize].get(i)
    }
}

/// The word for a count, as the panel says it.
fn many(n: usize, one: &str, more: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {more}") }
}

fn evenly<T>(mut v: Vec<T>, cap: usize) -> Vec<T> {
    if v.len() <= cap {
        return v;
    }
    let step = v.len() as f32 / cap as f32;
    let keep: Vec<usize> = (0..cap).map(|i| (i as f32 * step) as usize).collect();
    let mut out = Vec::with_capacity(cap);
    let mut k = 0;
    for (i, x) in v.drain(..).enumerate() {
        if k < keep.len() && keep[k] == i {
            out.push(x);
            k += 1;
        }
    }
    out
}

/// Where each kind of trouble is, as places to step to (at most a few thousand of each, spread over the lot).
fn places_of(r: &Report, pos: &[Vec3], tris: &[[u32; 3]], thin: f32, to_mm: f32) -> ([Vec<Place>; 5], [usize; 5]) {
    const CAP: usize = 4000;
    let mid = |e: &[u32; 2]| (pos[e[0] as usize] + pos[e[1] as usize]) * 0.5;
    let reach = |e: &[u32; 2]| (pos[e[0] as usize] - pos[e[1] as usize]).length();
    let walls = printcheck::thin_places(r, tris, pos, thin);
    let n_walls = walls.len();
    let walls: Vec<Place> = walls.into_iter().map(|(mut p, t, _)| {
        p.what = format!("Wall {:.2} mm thick", t * to_mm);
        p.size = p.size.max(thin);
        p
    }).collect();
    let holes: Vec<Place> = r
        .holes
        .iter()
        .map(|h| Place { at: h.centre, size: h.perimeter / std::f32::consts::TAU, what: if h.closed { format!("Hole about {:.1} mm across", h.perimeter / std::f32::consts::PI * to_mm) } else { "An open edge that doesn't come round".to_string() } })
        .collect();
    let n_holes = holes.len();
    let mut bad: Vec<Place> = r.nonmanifold.iter().map(|e| Place { at: mid(e), size: reach(e), what: "An edge three or more triangles share".to_string() }).collect();
    bad.extend(r.pinched.iter().map(|&v| Place { at: pos[v as usize], size: 0.0, what: "A point where two surfaces meet and no closer".to_string() }));
    let n_bad = bad.len();
    let mut flipped: Vec<Place> = r.conflicts.iter().map(|e| Place { at: mid(e), size: reach(e), what: "Two triangles disagree about which side is out".to_string() }).collect();
    for p in &r.inside_out {
        let c = p.tris.iter().map(|&t| tris[t as usize].iter().map(|&v| pos[v as usize]).sum::<Vec3>() / 3.0).sum::<Vec3>() / p.tris.len().max(1) as f32;
        let size = p.tris.iter().map(|&t| (pos[tris[t as usize][0] as usize] - c).length()).fold(0.0, f32::max);
        flipped.push(Place { at: c, size, what: format!("A closed part wound inside out ({} triangles)", p.tris.len()) });
    }
    let n_flipped = r.conflicts.len() + r.inside_out.len();
    let crossings: Vec<Place> = r
        .crossings
        .iter()
        .map(|p| {
            let c = |t: u32| tris[t as usize].iter().map(|&v| pos[v as usize]).sum::<Vec3>() / 3.0;
            Place { at: (c(p[0]) + c(p[1])) * 0.5, size: (c(p[0]) - c(p[1])).length(), what: "Two triangles pass through one another".to_string() }
        })
        .collect();
    let n_cross = crossings.len();
    ([evenly(walls, CAP), evenly(holes, CAP), evenly(bad, CAP), evenly(flipped, CAP), evenly(crossings, CAP)], [n_walls, n_holes, n_bad, n_flipped, n_cross])
}

impl BarroApp {
    /// A millimetre in the model's own units' worth: how many millimetres one of the object's own units is on screen and in a file.
    pub(super) fn mm_per_unit(&self) -> f32 {
        (self.print.unit.mm() * self.object.matrix3.x_axis.length()).max(1e-9)
    }

    /// Forgets what a check found (the model changed under it) and takes its tint off the clay.
    pub(super) fn check_clear(&mut self) {
        self.check.done = None;
        self.check.step = None;
        self.heat_update();
    }

    /// What the check found, as a tint for the clay.
    pub(super) fn check_tint(&self) -> Option<Arc<Vec<u8>>> {
        self.check.done.as_ref().map(|d| d.tint.clone())
    }

    pub(super) fn check_untint(&mut self) {
        if self.mesh.heat.take().is_some() {
            self.restream();
        }
    }

    /// The card is sent the whole mesh again, a slice a frame, with the old on screen until the new is whole.
    pub(super) fn restream(&mut self) {
        self.mesh_new = true;
        self.stream_new = true;
        self.stream_blank = false;
    }

    /// Starts the check on a worker (or, with `retint`, only the look at what it found by the limit now set).
    pub(super) fn check_start(&mut self, ctx: &Context, retint: bool) {
        if self.check.job.is_some() {
            return;
        }
        if let Err(why) = self.can_check() {
            self.files.say(why);
            return;
        }
        let known = if retint { self.check.done.as_ref().map(|d| d.report.clone()) } else { None };
        let retint = known.is_some();
        let snap = self.snapshot_active();
        let to_mm = self.mm_per_unit();
        let thin = self.check.thin_mm / to_mm;
        // The wall rays go four times as far as the limit, so a limit raised a little still has the numbers to go by.
        let settings = Settings { thin, reach: thin * 4.0, crossings: true, walls: true };
        let edits = self.files.edits.count();
        let progress = Progress::default();
        let cancel = Arc::new(AtomicBool::new(false));
        let (p, c, ctx2) = (progress.clone(), cancel.clone(), ctx.clone());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pool().install(|| {
                    let t = Instant::now();
                    let scene = snap.into_scene();
                    let say = |f: f32| {
                        p.set(f * 0.95);
                        ctx2.request_repaint();
                    };
                    let report = match known {
                        Some(r) => r,
                        None => {
                            let cancelled = || c.load(Ordering::Relaxed);
                            match printcheck::check(&scene.pos, &scene.tris, &settings, &say, &cancelled) {
                                Some(r) => Arc::new(r),
                                None => return Err(Stop::Cancelled),
                            }
                        }
                    };
                    let tint = printcheck::tint(&report, scene.pos.len(), &scene.tris, thin);
                    let (places, counts) = places_of(&report, &scene.pos, &scene.tris, thin, to_mm);
                    p.set(1.0);
                    Ok(Done { report, tint: Arc::new(tint), places, counts, tris: scene.tris.clone(), edits, thin, to_mm, ms: t.elapsed().as_secs_f32() * 1000.0 })
                })
            }));
            let done = done.unwrap_or_else(|_| Err(Stop::Failed("something went wrong inside Barro while doing this".to_string())));
            let _ = tx.send(done);
            ctx2.request_repaint();
        });
        self.check.job = Some(Job { progress, cancel, rx, retint });
    }

    fn can_check(&self) -> Result<(), &'static str> {
        if self.swapping() || self.history.busy() || self.mask_tools.busy() || self.active.is_some() || self.fixes.busy() {
            return Err("Wait for what's under way to finish");
        }
        if self.mesh.tris.len() < 4 {
            return Err("There's too little of the model to check");
        }
        Ok(())
    }

    /// Once a frame: takes a finished check, keeps what it found honest about the model, and draws the panel.
    pub(super) fn check_frame(&mut self, ctx: &Context) {
        if let Some(job) = &self.check.job {
            match job.rx.try_recv() {
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
                Err(TryRecvError::Disconnected) => self.check.job = None,
                Ok(result) => {
                    let job = self.check.job.take().unwrap();
                    match result {
                        Err(Stop::Cancelled) => {}
                        Err(Stop::Failed(why)) => self.files.problem = Some(format!("Couldn't check this model: {why}.")),
                        Ok(done) => {
                            self.check.last_ms = Some(done.ms);
                            if !job.retint {
                                self.check.step = None;
                            }
                            self.check.done = Some(done);
                            self.heat_update();
                            if let Some(k) = self.check.want_step.take() {
                                self.check_step(k, true);
                            }
                        }
                    }
                }
            }
        }
        // A model that isn't the one that was checked has nothing to show of it.
        if let Some(d) = &self.check.done {
            if !Arc::ptr_eq(&d.tris, &self.mesh.tris) {
                self.check_clear();
            }
        } else if self.mesh.heat.is_some() && self.check.job.is_none() && !self.splitfit.tinting() && self.orient.bits().is_none() {
            self.check_untint();
        }
        if let Some((f, left)) = self.check.want_fix {
            if self.check.done.is_some() && self.check.job.is_none() {
                if left == 0 {
                    self.check.want_fix = None;
                    self.check_fix(ctx, f);
                } else {
                    self.check.want_fix = Some((f, left - 1));
                    ctx.request_repaint();
                }
            }
        }
        if self.check.wants_run() && self.check.job.is_none() && !self.mesh_new && !self.swapping() {
            self.check_start(ctx, false);
        }
        self.orient_frame(ctx);
        self.check_panel(ctx);
    }

    /// The bits of the kinds that are on, for the card; none when nothing has been found or the panel is shut.
    pub(super) fn check_bits(&self) -> Option<u32> {
        if self.mesh.heat.is_none() {
            return None;
        }
        let (c, o) = (self.check.done.is_some().then_some(self.check.shown & 31), self.orient.bits());
        (c.is_some() || o.is_some()).then(|| c.unwrap_or(0) | o.unwrap_or(0))
    }

    pub(super) fn check_step_clear(&mut self) {
        self.check.step = None;
    }

    fn check_step(&mut self, kind: Kind, forward: bool) {
        let Some(d) = &self.check.done else { return };
        let n = d.places[kind as usize].len();
        if n == 0 {
            return;
        }
        let next = match self.check.step {
            Some((k, i)) if k == kind => if forward { (i + 1) % n } else { (i + n - 1) % n },
            _ => 0,
        };
        self.check.step = Some((kind, next));
        self.orient.step_clear();
        self.check.shown |= kind.bit();
        let scale = self.object.matrix3.x_axis.length();
        let place = &d.places[kind as usize][next];
        let at = self.object.transform_point3(place.at);
        let model = self.mesh.bounds().radius() * scale;
        let size = (place.size * scale * 3.0).max(model * 0.4);
        self.cam.frame(at, size.min(model));
    }

    /// The ring drawn round the place stepped to.
    pub(super) fn check_paint(&self, painter: &egui::Painter, rect: Rect) {
        let Some(place) = self.check.marker().or_else(|| self.orient.marker()) else { return };
        let aspect = rect.width() / rect.height().max(1.0);
        let vp = self.cam.projection(aspect) * self.cam.view();
        let w = self.object.transform_point3(place.at);
        let c = vp * Vec4::new(w.x, w.y, w.z, 1.0);
        if c.w <= 1e-6 {
            return;
        }
        let (x, y) = (c.x / c.w, c.y / c.w);
        let at = Pos2::new(rect.min.x + (x * 0.5 + 0.5) * rect.width(), rect.min.y + (0.5 - y * 0.5) * rect.height());
        // Its size on the screen: a point `size` away, sideways to the view.
        let right = self.cam.view().inverse().x_axis.truncate();
        let edge = vp * Vec4::new(w.x + right.x * place.size * self.object.matrix3.x_axis.length(), w.y + right.y * place.size * self.object.matrix3.x_axis.length(), w.z + right.z * place.size * self.object.matrix3.x_axis.length(), 1.0);
        let ex = rect.min.x + (edge.x / edge.w * 0.5 + 0.5) * rect.width();
        let r = ((ex - at.x).abs() + 12.0).clamp(16.0, 120.0);
        let col = pal().accent;
        painter.circle_stroke(at, r + 2.0, Stroke::new(3.0, Color32::from_black_alpha(140)));
        painter.circle_stroke(at, r, Stroke::new(2.0, col));
        for d in [Vec2::X, Vec2::Y] {
            painter.line_segment([at - d * (r + 8.0), at - d * (r - 4.0)], Stroke::new(2.0, col));
            painter.line_segment([at + d * (r - 4.0), at + d * (r + 8.0)], Stroke::new(2.0, col));
        }
    }

    fn check_panel(&mut self, ctx: &Context) {
        if !self.check.open {
            return;
        }
        let p = pal();
        let (mut open, mut run, mut retint, mut stop) = (true, false, false, false);
        let mut step: Option<(Kind, bool)> = None;
        let mut fix: Option<Fix> = None;
        let mm = self.mm_per_unit();
        let masked = !self.mesh.mask.is_empty();
        let busy = self.check.job.is_some();
        let progress = self.check.job.as_ref().map(|j| (j.progress.get(), j.retint));
        let stale = self.check.done.as_ref().is_some_and(|d| d.edits != self.files.edits.count());
        let can_fix = self.can_fix().is_ok() && self.check.done.is_some();
        egui::Window::new("Print check").open(&mut open).collapsible(false).resizable(false).anchor(Align2::RIGHT_TOP, [-16.0 - crate::layout::right_in(ctx), 64.0]).show(ctx, |ui| {
            ui.set_min_width(380.0);
            ui.label(RichText::new("What would stop this model printing, found and painted on the clay.").color(p.text_2));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let label = if self.check.done.is_some() { "Check again" } else { "Check" };
                if ui.add_enabled(!busy, egui::Button::new(label)).on_hover_text("Looks at a copy of the model on a worker: the sculpting carries on").clicked() {
                    run = true;
                }
                if let Some((f, again)) = progress {
                    ui.label(RichText::new(format!("{} {:.0}%", if again { "Looking" } else { "Checking" }, f * 100.0)).font(theme::mono(12.0)).color(p.text_2));
                    if ui.small_button("Stop").clicked() {
                        stop = true;
                    }
                }
            });
            let before = self.check.thin_mm;
            let slider = ui.horizontal(|ui| {
                ui.label("Thinnest wall");
                ui.add(egui::Slider::new(&mut self.check.thin_mm, 0.2..=5.0).suffix(" mm").logarithmic(true).max_decimals(2))
            });
            slider.response.on_hover_text("Walls thinner than this are painted: 1 mm for most resin and 1.2 for FDM nozzles");
            if self.check.thin_mm != before {
                self.check.retint_wanted = true;
            }
            if self.check.retint_wanted && !ui.input(|i| i.pointer.any_down()) && !slider.inner.dragged() {
                self.check.retint_wanted = false;
                if self.check.done.as_ref().is_some_and(|d| d.report.reach >= self.check.thin_mm / mm) {
                    retint = true;
                } else if self.check.done.is_some() {
                    run = true;
                }
            }
            ui.add_space(4.0);
            ui.separator();
            if self.check.done.is_none() {
                ui.label(RichText::new("Press Check to look for holes, edges that don't close, flipped or crossing triangles and thin walls.").font(theme::medium(11.5)).color(p.text_3));
            }
            for k in KINDS {
                let n = self.check.count_of(k);
                let has = self.check.done.is_some();
                ui.horizontal(|ui| {
                    let (sw, _) = ui.allocate_exact_size(Vec2::new(12.0, 12.0), Sense::hover());
                    let [r, g, b] = printcheck::colour_of(k.slot());
                    ui.painter().rect_filled(sw, 3.0, Color32::from_rgb(r, g, b));
                    let mut on = self.check.shown & k.bit() != 0;
                    if ui.checkbox(&mut on, "").on_hover_text("Show it on the model").changed() {
                        self.check.shown ^= k.bit();
                        self.drawn = None;
                    }
                    let name = ui.label(RichText::new(k.name()).color(if has && n == 0 { p.text_3 } else { p.text })).on_hover_text(k.about());
                    ui.add_space((118.0 - name.rect.width()).max(0.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if has && n > 0 {
                            let here = self.check.step.filter(|(sk, _)| *sk == k).map(|(_, i)| i + 1);
                            let total = self.check.done.as_ref().map_or(0, |d| d.places[k as usize].len());
                            if ui.small_button("\u{25b6}").on_hover_text("Show me the next").clicked() {
                                step = Some((k, true));
                            }
                            if ui.small_button("\u{25c0}").on_hover_text("Show me the one before").clicked() {
                                step = Some((k, false));
                            }
                            let text = match here {
                                Some(i) => format!("{i} of {total}"),
                                None => "Show me".to_string(),
                            };
                            ui.label(RichText::new(text).font(theme::mono(11.5)).color(p.text_2));
                        }
                        let text = if !has { "-".to_string() } else if n == 0 { "none".to_string() } else { n.to_string() };
                        ui.label(RichText::new(text).font(theme::mono(12.0)).color(if has && n > 0 { p.warn } else { p.text_3 }));
                    });
                });
            }
            if let Some(d) = &self.check.done {
                let r = &d.report;
                ui.add_space(2.0);
                let mut lines = vec![format!("{} in {}", many(r.parts, "part", "parts"), crate::io::group_digits(r.tris))];
                if !r.open.is_empty() {
                    lines.push(many(r.open.len(), "open edge", "open edges"));
                }
                if !r.inside_out.is_empty() {
                    lines.push(many(r.inside_out.len(), "part inside out", "parts inside out"));
                }
                ui.label(RichText::new(lines.join(", ")).font(theme::medium(11.5)).color(p.text_3));
                if let Some(pl) = self.check.marker() {
                    ui.label(RichText::new(pl.what.clone()).font(theme::medium(12.0)).color(p.accent));
                }
                ui.label(RichText::new(format!("Checked in {:.0} ms", d.ms)).font(theme::mono(11.0)).color(p.text_3));
                if stale {
                    ui.label(RichText::new("The model has changed since: check again.").color(p.warn));
                }
                ui.add_space(4.0);
                ui.separator();
                ui.label(RichText::new("Fixes").font(theme::semibold(12.5)).color(p.text));
                let holes = self.check.count_of(Kind::Holes);
                let thin = self.check.count_of(Kind::Walls);
                let nasty = self.check.count_of(Kind::NonManifold) + self.check.count_of(Kind::Flipped) + self.check.count_of(Kind::Crossings);
                ui.horizontal(|ui| {
                    ui.add(egui::Slider::new(&mut self.check.close_mm, 1.0..=60.0).suffix(" mm").logarithmic(true).max_decimals(1));
                    if ui.add_enabled(can_fix && holes > 0, egui::Button::new("Close holes")).on_hover_text("Caps every closed hole up to this wide with even triangles, in a face set of its own. A bigger opening is left: it may be meant. One undo step").clicked() {
                        fix = Some(Fix::Close);
                    }
                });
                ui.horizontal(|ui| {
                    if ui.add_enabled(can_fix && thin > 0, egui::Button::new("Thicken thin walls")).on_hover_text("Moves the thin points outward until the wall is the limit above, spreading the push so no spike is left. One undo step").clicked() {
                        fix = Some(Fix::Thicken);
                    }
                    if ui.add_enabled(can_fix && thin > 0, egui::Button::new("Mask the thin parts")).on_hover_text("Puts the thin parts in the mask, to inflate them with a brush, or to thicken only the masked area").clicked() {
                        fix = Some(Fix::MaskThin);
                    }
                });
                if masked {
                    ui.checkbox(&mut self.check.only_masked, "Thicken only the masked area").on_hover_text("Off, every thin wall is thickened; on, only where the mask is");
                }
                if ui.add_enabled(can_fix && nasty > 0, egui::Button::new("Remesh to fix the rest")).on_hover_text("A voxel remesh makes one even, closed surface of the lot: non-manifold edges, flipped parts and passing-through all go. It rebuilds the model's triangles, and undoes in one step").clicked() {
                    fix = Some(Fix::Remesh);
                }
            }
            self.orient_section(ui, ctx);
        });
        if !open {
            self.check.open = false;
        }
        if stop {
            if let Some(j) = self.check.job.take() {
                j.cancel.store(true, Ordering::Relaxed);
            }
        }
        if run {
            self.check_start(ctx, false);
        } else if retint {
            self.check_start(ctx, true);
        }
        if let Some((k, forward)) = step {
            self.check_step(k, forward);
        }
        if let Some(f) = fix {
            self.check_fix(ctx, f);
        }
    }

    fn check_fix(&mut self, ctx: &Context, fix: Fix) {
        let Some(d) = &self.check.done else { return };
        let report = d.report.clone();
        let mm = d.to_mm;
        let target = self.check.thin_mm / mm;
        let only_masked = self.check.only_masked;
        match fix {
            Fix::Close => {
                let largest = std::f32::consts::PI * self.check.close_mm / mm;
                self.fix_start(ctx, "Close holes", "", Box::new(move |g: &Given, ctl: &crate::remesh::Ctl| {
                    let s = g.scene;
                    let fixed = crate::printfix::close_holes(&s.pos, &report.holes, largest);
                    if fixed.closed == 0 {
                        return Err(Stop::Failed("no hole there is small enough to close, or that comes round".to_string()));
                    }
                    (ctl.say)(0.5);
                    let mut pos = s.pos.clone();
                    pos.extend(fixed.points.iter().copied());
                    let mut tris = s.tris.to_vec();
                    let old = tris.len();
                    tris.extend(fixed.tris.iter().copied());
                    let mut mask = g.mask.to_vec();
                    if !mask.is_empty() {
                        mask.resize(pos.len(), 0.0);
                    }
                    let mut hidden: Vec<u64> = s.hidden.to_vec();
                    if !hidden.is_empty() {
                        hidden.resize(crate::hide::words_for(tris.len()), 0);
                    }
                    // The caps are a face set of their own, so they can be told from what was there.
                    let top = s.sets.iter().copied().max().unwrap_or(0);
                    let mut sets: Vec<u16> = s.sets.to_vec();
                    if top < u16::MAX {
                        sets.resize(old, 0);
                        sets.resize(tris.len(), top + 1);
                    }
                    let left = if fixed.skipped > 0 { format!(", {} left (too big, or open ended)", fixed.skipped) } else { String::new() };
                    Ok(FixOut { main: Part { pos, tris, mask, hidden, sets }, piece: None, extras: Vec::new(), say: format!("Closed {}{left}", many(fixed.closed, "hole", "holes")) })
                }));
            }
            Fix::Thicken | Fix::MaskThin => {
                if report.thickness.is_empty() {
                    self.files.say("Check the walls first");
                    return;
                }
                let thin = d.thin;
                let thicken = fix == Fix::Thicken;
                let label = if thicken { "Thicken thin walls" } else { "Mask the thin parts" };
                self.fix_start(ctx, label, "", Box::new(move |g: &Given, ctl: &crate::remesh::Ctl| {
                    let s = g.scene;
                    let adj = Adjacency::build(&s.tris, s.pos.len());
                    (ctl.say)(0.3);
                    let (pos, mask, say) = if thicken {
                        let weight: Vec<f32> = if only_masked && !g.mask.is_empty() { g.mask.to_vec() } else { Vec::new() };
                        let by = crate::printfix::thicken_by(&report.thickness, target, &adj, 4, &weight);
                        let moved = by.iter().filter(|&&b| b > 0.0).count();
                        if moved == 0 {
                            return Err(Stop::Failed("nothing there needs thickening".to_string()));
                        }
                        let normals = printcheck::vertex_normals(&s.pos, &s.tris);
                        (crate::printfix::thickened(&s.pos, &normals, &by), g.mask.to_vec(), format!("Thickened {} points towards {:.2} mm", crate::io::group_digits(moved), target * mm))
                    } else {
                        let m = crate::printfix::thin_mask(&report.thickness, thin, &adj, 3);
                        let mut mask = g.mask.to_vec();
                        mask.resize(s.pos.len(), 0.0);
                        for (a, b) in mask.iter_mut().zip(&m) {
                            *a = a.max(*b);
                        }
                        (s.pos.clone(), mask, "The thin parts are masked".to_string())
                    };
                    Ok(FixOut { main: Part { pos, tris: s.tris.to_vec(), mask, hidden: s.hidden.to_vec(), sets: s.sets.to_vec() }, piece: None, extras: Vec::new(), say })
                }));
            }
            Fix::Remesh => {
                self.remesh.set_size(0.0);
                self.remesh_ask(ctx);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fix {
    Close,
    Thicken,
    MaskThin,
    Remesh,
}
