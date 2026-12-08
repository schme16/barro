//! The window's side of booleans: the **Boolean** menu and panel (pick the second object, join, subtract or intersect, an optional smooth
//! blend), the worker that makes it (`boolean.rs` for the exact one, `blend.rs` for the blend), the pill that says how far along it is and
//! lets you stop it, the seam drawn on the surface while you set it up, and the swap of the result into the window (the same swap a
//! remesh uses, so it undoes in one step and the card gets it a slice a frame).
//!
//! The object in hand is the first and the one picked is the second. The result is made in the first's own space and takes its place;
//! the second is used up (undo brings it back, with its own history), unless you keep it.

use crate::theme::Menus as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use egui::{Align2, Context, RichText};
use glam::{Affine3A, Vec3};

use super::BarroApp;
use super::levels::{pool, short_count};
use crate::blend::{self, Model};
use crate::boolean::{self, Op, Options};
use crate::cutparts::{Input, Part};
use crate::history::MeshData;
use crate::io::Progress;
use crate::io::snapshot::PageCache;
use crate::mesh::SculptMesh;
use crate::multires::MAX_TRIS;
use crate::remesh::{self, Ctl, Stop};
use crate::theme::{self, pal};

/// What a finished boolean brings back.
struct Done {
    mesh: SculptMesh,
    pos_cache: PageCache<Vec3>,
    before: MeshData,
    after: MeshData,
    report: Option<boolean::Report>,
    worker_ms: f32,
}

struct Job {
    op: Op,
    smooth: bool,
    /// The second object's name, and its number if it is used up.
    second: String,
    used_up: Option<u64>,
    progress: Progress,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Result<Done, Stop>>,
    started: Instant,
}

/// The last boolean's numbers, for the bench.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub smooth: bool,
    pub from: usize,
    pub tris: usize,
    pub pairs: usize,
    pub split: usize,
    pub seam_tris: usize,
    pub tries: usize,
    pub worker_ms: f32,
    pub wall_ms: f32,
    pub swap_ms: f32,
}

/// Where the two objects meet, worked out on a worker for as long as the panel is showing, so the seam can be drawn on the surface.
struct Seam {
    key: Key,
    /// The seam as lines of points, in the first object's own space.
    lines: Vec<Vec<Vec3>>,
    rx: Option<(Receiver<Option<Vec<Vec<Vec3>>>>, Arc<AtomicBool>)>,
}

/// What a seam was worked out from: if any of it changes, the seam does.
#[derive(Clone, PartialEq, Debug)]
struct Key {
    first: u64,
    second: u64,
    steps: (Option<u64>, Option<u64>),
    sizes: (usize, usize),
    moved: [u32; 24],
}

pub struct Boolean {
    /// The floating panel is open (from the Objects panel, or the menu's own button).
    pub open: bool,
    op: Op,
    /// The object picked as the second, by its number.
    second: Option<u64>,
    smooth: bool,
    /// The blend's width, in the first object's units. Starts at a twentieth of its width until you move it.
    pub(super) radius: f32,
    /// The blend's voxel size.
    pub(super) size: f32,
    chosen: (bool, bool),
    keep: bool,
    /// The surface area of each, and what they were worked out for.
    areas: Option<((usize, usize), f32, f32)>,
    job: Option<Job>,
    /// Asking whether to drop the levels before going on.
    confirm: bool,
    said: Option<(Instant, String)>,
    ids: Option<(egui::Id, egui::Id)>,
    seam: Option<Seam>,
    /// The rows were drawn this frame, so the seam shows.
    shown: bool,
    pub last: Option<Timing>,
    pub(super) demo: Option<super::boolean_bench::Demo>,
}

impl Default for Boolean {
    fn default() -> Boolean {
        Boolean { open: false, op: Op::Join, second: None, smooth: false, radius: 0.0, size: 0.0, chosen: (false, false), keep: false, areas: None, job: None, confirm: false, said: None, ids: None, seam: None, shown: false, last: None, demo: super::boolean_bench::Demo::from_env() }
    }
}

impl Boolean {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// Drops one under way (a new or opened model): the worker is told to stop.
    pub fn cancel(&mut self) {
        if let Some(j) = self.job.take() {
            j.cancel.store(true, Ordering::Relaxed);
        }
        if let Some(s) = self.seam.take()
            && let Some((_, c)) = s.rx
        {
            c.store(true, Ordering::Relaxed);
        }
        self.confirm = false;
        self.said = None;
    }

    /// Sets what the bench asks for.
    pub fn set(&mut self, op: Op, smooth: bool, radius: f32, size: f32, keep: bool) {
        (self.op, self.smooth, self.keep) = (op, smooth, keep);
        if radius > 0.0 {
            self.radius = radius;
            self.chosen.0 = true;
        }
        if size > 0.0 {
            self.size = size;
            self.chosen.1 = true;
        }
    }

    pub fn pick(&mut self, id: u64) {
        self.second = Some(id);
    }

    /// The panel opens set to join the object in hand with this one (from the Objects panel's "Join as one surface").
    pub fn offer_join(&mut self, id: u64) {
        self.op = Op::Join;
        self.second = Some(id);
        self.open = true;
    }
}

fn verb(op: Op, smooth: bool) -> &'static str {
    match (op, smooth) {
        (Op::Join, false) => "Join",
        (Op::Join, true) => "Join, blended",
        (Op::Subtract, false) => "Subtract",
        (Op::Subtract, true) => "Subtract, blended",
        (Op::Intersect, false) => "Intersect",
        (Op::Intersect, true) => "Intersect, blended",
    }
}

fn into_mesh(p: Part) -> SculptMesh {
    MeshData { pos: p.pos, tris: Arc::new(p.tris), mask: p.mask, colour: Default::default(), hidden: Arc::new(p.hidden), sets: Arc::new(p.sets), multi: None, layers: None, skin: None }.into_mesh()
}

/// A size said the way the remesh menu says it: "0.0123".
fn size_text(size: f32) -> String {
    if size >= 1.0 { format!("{size:.2}") } else if size >= 0.1 { format!("{size:.3}") } else { format!("{size:.4}") }
}

/// The ends of the seam's segments joined into lines, so a thick stroke along it has no overlap at the joins.
fn chain(segments: &[[Vec3; 2]]) -> Vec<Vec<Vec3>> {
    use std::collections::HashMap;
    let key = |p: Vec3| [p.x.to_bits(), p.y.to_bits(), p.z.to_bits()];
    let mut at: HashMap<[u32; 3], Vec<usize>> = HashMap::new();
    for (i, s) in segments.iter().enumerate() {
        at.entry(key(s[0])).or_default().push(i);
        at.entry(key(s[1])).or_default().push(i);
    }
    let mut used = vec![false; segments.len()];
    let mut out = Vec::new();
    for start in 0..segments.len() {
        if used[start] {
            continue;
        }
        used[start] = true;
        let mut line = std::collections::VecDeque::from([segments[start][0], segments[start][1]]);
        for front in [false, true] {
            loop {
                let end = if front { *line.front().expect("two points") } else { *line.back().expect("two points") };
                let next = at.get(&key(end)).and_then(|v| v.iter().copied().find(|&i| !used[i]));
                let Some(i) = next else { break };
                used[i] = true;
                let s = segments[i];
                let far = if key(s[0]) == key(end) { s[1] } else { s[0] };
                if front {
                    line.push_front(far);
                } else {
                    line.push_back(far);
                }
            }
        }
        out.push(line.into_iter().collect());
    }
    out
}

impl BarroApp {
    /// The objects other than the one in hand, as (position in the list, number, name).
    fn others(&self) -> Vec<(usize, u64, String)> {
        (0..self.objs.len()).filter(|&i| i != self.objs.active).map(|i| (i, self.objs.list[i].id, self.objs.list[i].name.clone())).collect()
    }

    /// The second object's place in the list, when it's still there and isn't the one in hand.
    fn second_index(&self) -> Option<usize> {
        let id = self.boolean.second?;
        self.objs.index_of(id).filter(|&i| i != self.objs.active && self.objs.list[i].parked.is_some())
    }

    /// What stops a boolean starting.
    pub(super) fn can_boolean(&self) -> Result<(), &'static str> {
        if let Some(why) = self.objs.why_not() {
            return Err(why);
        }
        if self.swapping() || self.history.busy() || self.mask_tools.busy() || self.active.is_some() {
            return Err("Wait for what's under way to finish");
        }
        let Some(j) = self.second_index() else { return Err("Pick a second object first") };
        if self.mesh.tris.len() < 4 || self.objs.list[j].parked.as_ref().is_some_and(|s| s.mesh.tris.len() < 4) {
            return Err("There's too little of the model to combine");
        }
        if !self.boolean.keep && self.objs.is_locked(j) {
            return Err("The second object is locked, and this uses it up: unlock it, or keep it");
        }
        Ok(())
    }

    /// Joins the object `id` (just made: a tube, a lathe or a trace) to the one in hand, cuts it out or trims to it (`op`), exactly or with
    /// a smooth blend of this width, and uses it up. It leaves the panel's own choices as they were. Says why when it can't.
    pub(super) fn boolean_with(&mut self, ctx: &Context, id: u64, op: Op, blend: Option<f32>) -> Result<(), &'static str> {
        let b = &mut self.boolean;
        let was = (b.op, b.smooth, b.radius, b.chosen.0, b.keep, b.second);
        (b.op, b.smooth, b.keep, b.second) = (op, blend.is_some(), false, Some(id));
        if let Some(r) = blend {
            (b.radius, b.chosen.0) = (r, true);
        }
        let restore = |app: &mut BarroApp| {
            let b = &mut app.boolean;
            (b.op, b.smooth, b.radius, b.chosen.0, b.keep) = (was.0, was.1, was.2, was.3, was.4);
        };
        if let Err(why) = self.can_boolean() {
            restore(self);
            self.boolean.second = was.5;
            return Err(why);
        }
        if self.mesh.multi.is_some() {
            // It asks whether to drop the levels first, with these settings, which stay until it is answered.
            self.boolean.confirm = true;
            return Ok(());
        }
        let started = self.boolean_start(ctx);
        restore(self);
        if started { Ok(()) } else { Err("the Boolean wouldn't start") }
    }

    /// Picks a second object if none is, and works out the defaults the sliders start from.
    fn boolean_prepare(&mut self) {
        if self.second_index().is_none() {
            self.boolean.second = self.others().first().map(|o| o.1);
        }
        let Some(j) = self.second_index() else { return };
        let sizes = (self.mesh.tris.len(), self.objs.list[j].parked.as_ref().map_or(0, |s| s.mesh.tris.len()));
        if self.boolean.areas.is_none_or(|a| a.0 != sizes) {
            let a = remesh::area_estimate(&self.mesh.pos, &self.mesh.tris);
            let b = self.objs.list[j].parked.as_ref().map_or(0.0, |s| remesh::area_estimate(&s.mesh.pos, &s.mesh.tris));
            self.boolean.areas = Some((sizes, a, b));
        }
        let (_, a, b) = self.boolean.areas.expect("just made");
        if !self.boolean.chosen.1 || self.boolean.size <= 0.0 {
            self.boolean.size = remesh::size_for(a + b, sizes.0.max(sizes.1).clamp(50_000, 1_000_000));
        }
        if !self.boolean.chosen.0 || self.boolean.radius <= 0.0 {
            self.boolean.radius = self.mesh.bounds().radius() * 2.0 * 0.05;
        }
    }

    /// The sizes the voxel slider runs between.
    fn boolean_size_range(&self) -> (f32, f32) {
        let area = self.boolean.areas.map_or(1.0, |a| a.1 + a.2);
        let finest = remesh::size_for(area, MAX_TRIS / 2);
        let widest = (self.mesh.bounds().radius() * 2.0 / 6.0).max(finest * 2.0);
        (finest, widest)
    }

    /// Asks for the boolean: after saying what it drops, if the first has levels.
    pub(super) fn boolean_ask(&mut self, ctx: &Context) {
        if self.can_boolean().is_err() {
            return;
        }
        if self.mesh.multi.is_some() {
            self.boolean.confirm = true;
        } else {
            self.boolean_start(ctx);
        }
    }

    /// Starts it on a worker. Returns whether it did.
    pub(super) fn boolean_start(&mut self, ctx: &Context) -> bool {
        self.boolean.confirm = false;
        if self.can_boolean().is_err() {
            return false;
        }
        self.boolean_prepare();
        let Some(j) = self.second_index() else { return false };
        let (op, smooth, radius, size, keep) = (self.boolean.op, self.boolean.smooth, self.boolean.radius, self.boolean.size, self.boolean.keep);
        if smooth {
            let (_, a, b) = self.boolean.areas.unwrap_or_default();
            if remesh::estimate_tris(a + b, size) > MAX_TRIS {
                self.files.problem = Some(format!("A voxel size of {} would make over {} million triangles, more than Barro holds.\n\nTry a bigger one.", size_text(size), MAX_TRIS / 1_000_000));
                return false;
            }
        }
        let (second_id, second_name) = (self.objs.list[j].id, self.objs.list[j].name.clone());
        let (b_data, b_adj) = {
            let m = &self.objs.list[j].parked.as_ref().expect("checked").mesh;
            (MeshData::of(m), m.adj.clone())
        };
        let to_first: Affine3A = self.object.inverse() * self.objs.list[j].transform;
        let a_adj = self.mesh.adj.clone();
        let a_multi = self.mesh.multi.clone();
        let snap = self.snapshot_active();
        let progress = Progress::default();
        let cancel = Arc::new(AtomicBool::new(false));
        let (p, c, ctx2) = (progress.clone(), cancel.clone(), ctx.clone());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pool().install(|| {
                    let t = Instant::now();
                    let scene = snap.into_scene();
                    let mask: Vec<f32> = scene.layers.iter().find(|l| l.name == crate::mask::LAYER).map(|l| l.values.clone()).unwrap_or_default();
                    let before = MeshData { pos: scene.pos.clone(), tris: scene.tris.clone(), mask: mask.clone(), colour: scene.colour.clone(), hidden: scene.hidden.clone(), sets: scene.sets.clone(), multi: a_multi, layers: None, skin: None };
                    let say = |f: f32| {
                        p.set(f * 0.95);
                        ctx2.request_repaint();
                    };
                    let ctl = Ctl { say: &say, cancel: &c };
                    let (b_pos, b_tris) = boolean::into_frame(&b_data.pos, &b_data.tris, to_first);
                    let top_a = scene.sets.iter().copied().max().unwrap_or(0);
                    let top_b = b_data.sets.iter().copied().max().unwrap_or(0);
                    let (mesh, report) = if smooth {
                        let blend::Blended { mesh: out, fillet } = blend::blend(&Model { pos: &scene.pos, tris: &scene.tris, adj: &a_adj }, &Model { pos: &b_pos, tris: &b_tris, adj: &b_adj }, op, radius, size, &ctl)?;
                        let (_, all_tris) = blend::combined(&Model { pos: &scene.pos, tris: &scene.tris, adj: &a_adj }, &Model { pos: &b_pos, tris: &b_tris, adj: &b_adj });
                        // What each new point took from the two models, laid end to end (the second's after the first's).
                        let mask_all: Vec<f32> = if mask.is_empty() && b_data.mask.is_empty() {
                            Vec::new()
                        } else {
                            let mut m = mask.clone();
                            m.resize(scene.pos.len(), 0.0);
                            m.extend_from_slice(&b_data.mask);
                            m.resize(scene.pos.len() + b_pos.len(), 0.0);
                            m
                        };
                        let sets_all: Vec<u16> = if scene.sets.is_empty() && b_data.sets.is_empty() {
                            Vec::new()
                        } else {
                            let mut s: Vec<u16> = scene.sets.to_vec();
                            s.resize(scene.tris.len(), 0);
                            s.extend(b_data.sets.iter().map(|&x| if x == 0 { 0 } else { x.saturating_add(top_a) }));
                            s.resize(scene.tris.len() + b_tris.len(), 0);
                            s
                        };
                        let hidden_all: Vec<u64> = if scene.hidden.is_empty() && b_data.hidden.is_empty() {
                            Vec::new()
                        } else {
                            let total = scene.tris.len() + b_tris.len();
                            let mut h = vec![0u64; crate::hide::words_for(total)];
                            let n = scene.hidden.len().min(h.len());
                            h[..n].copy_from_slice(&scene.hidden[..n]);
                            for t in 0..b_tris.len() {
                                if b_data.hidden.get(t >> 6).is_some_and(|w| w >> (t & 63) & 1 == 1) {
                                    let at = scene.tris.len() + t;
                                    h[at >> 6] |= 1 << (at & 63);
                                }
                            }
                            h
                        };
                        let mask_after = if mask_all.is_empty() { Vec::new() } else { remesh::carry(&mask_all, &all_tris, &out.source) };
                        let mut sets_after = crate::faceset::carry_remesh(&sets_all, &out.tris, &out.source);
                        // The fillet (every triangle whose three points are within the blend's width of both surfaces) is a face set of its own, as the exact seam is.
                        let seam_set = if (top_a as u32 + top_b as u32) < u16::MAX as u32 { top_a + top_b + 1 } else { 0 };
                        if seam_set != 0 {
                            for (ti, t) in out.tris.iter().enumerate() {
                                if t.iter().all(|&v| fillet[v as usize]) {
                                    if sets_after.is_empty() {
                                        sets_after = vec![0; out.tris.len()];
                                    }
                                    sets_after[ti] = seam_set;
                                }
                            }
                        }
                        let hidden_after = crate::hide::carry_remesh(&hidden_all, &out.tris, &out.source);
                        (MeshData { pos: out.pos, tris: Arc::new(out.tris), mask: mask_after, colour: Default::default(), hidden: Arc::new(hidden_after), sets: Arc::new(sets_after), multi: None, layers: None, skin: None }.into_mesh(), None)
                    } else {
                        let a_in = Input { pos: &scene.pos, tris: &scene.tris, mask: &mask, hidden: &scene.hidden, sets: &scene.sets };
                        let b_in = Input { pos: &b_pos, tris: &b_tris, mask: &b_data.mask, hidden: &b_data.hidden, sets: &b_data.sets };
                        let seam_set = if (top_a as u32 + top_b as u32) < u16::MAX as u32 { top_a + top_b + 1 } else { 0 };
                        let out = boolean::run(&a_in, &b_in, &Options { op, seam_set }, &ctl)?;
                        (into_mesh(out.part), Some(out.report))
                    };
                    // The colour of each new point is that of the nearest place on either model (the second's moved into the first's space).
                    let mut mesh = mesh;
                    let colour = crate::colour::carry_nearest(&[(&scene.pos, &scene.tris, &scene.colour), (&b_pos, &b_tris, &b_data.colour)], &mesh.pos);
                    if !colour.is_empty() {
                        mesh.colour.install(colour);
                    }
                    let after = MeshData::of(&mesh);
                    let pos_cache = PageCache::build(&mesh.pos);
                    p.set(1.0);
                    Ok(Done { mesh, pos_cache, before, after, report, worker_ms: t.elapsed().as_secs_f32() * 1000.0 })
                })
            }));
            let done = done.unwrap_or_else(|_| Err(Stop::Failed("something went wrong inside Barro while doing this".to_string())));
            let _ = tx.send(done);
            ctx2.request_repaint();
        });
        self.boolean.job = Some(Job { op, smooth, second: second_name, used_up: (!keep).then_some(second_id), progress, cancel, rx, started: Instant::now() });
        true
    }

    /// Once a frame: takes a finished boolean and swaps it in, and draws the panel, the pill and the question about levels.
    pub(super) fn boolean_frame(&mut self, ctx: &Context) {
        self.boolean_demo(ctx);
        if let Some(job) = &self.boolean.job {
            match job.rx.try_recv() {
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
                Err(TryRecvError::Disconnected) => self.boolean.job = None,
                Ok(result) => {
                    let job = self.boolean.job.take().unwrap();
                    match result {
                        Err(Stop::Cancelled) => {}
                        Err(Stop::Failed(why)) => self.files.problem = Some(format!("Couldn't combine these: {why}.\n\nThey're as they were.")),
                        Ok(done) => self.boolean_land(done, &job),
                    }
                }
            }
        }
        if self.boolean.open {
            let mut open = true;
            egui::Window::new("Boolean").open(&mut open).collapsible(false).resizable(false).anchor(Align2::RIGHT_TOP, [-16.0 - crate::layout::right_in(ctx), 64.0]).show(ctx, |ui| {
                self.boolean_rows(ui);
            });
            self.boolean.open = open;
        }
        self.boolean_seam_frame(ctx);
        self.boolean_ui(ctx);
        // The menu and the panel say again next frame whether they're showing.
        self.boolean.shown = false;
    }

    fn boolean_land(&mut self, done: Done, job: &Job) {
        let swap = Instant::now();
        let Done { mesh, pos_cache, before, after, report, worker_ms } = done;
        let from = self.mesh.tris.len();
        let parent = self.objs.current().id;
        self.adopt_mesh(mesh, pos_cache, before, after);
        let name = match job.op {
            Op::Join => format!("Join with {}{}", job.second, if job.smooth { ", blended" } else { "" }),
            Op::Subtract => format!("Subtract {}{}", job.second, if job.smooth { ", blended" } else { "" }),
            Op::Intersect => format!("Intersect with {}{}", job.second, if job.smooth { ", blended" } else { "" }),
        };
        self.history.label(name);
        // The second object goes with the step: undo brings it back, redo takes it away again (`splitlink.rs`).
        if let Some(id) = job.used_up
            && let Some(at) = self.objs.index_of(id)
        {
            let step = self.history.newest();
            let object = self.objs.list.remove(at);
            if self.objs.active > at {
                self.objs.active -= 1;
            }
            if let Some(r) = &mut self.renderer {
                r.forget(id);
            }
            if let Some(step) = step {
                self.splits.add_consumed(parent, step, at, object);
            }
            self.boolean.second = None;
        }
        self.drawn = None;
        self.files.changed();
        let tris = self.mesh.tris.len();
        let r = report.unwrap_or_default();
        self.boolean.last = Some(Timing { smooth: job.smooth, from, tris, pairs: r.pairs, split: r.split_a + r.split_b, seam_tris: r.seam_tris, tries: r.tries, worker_ms, wall_ms: job.started.elapsed().as_secs_f32() * 1000.0, swap_ms: swap.elapsed().as_secs_f32() * 1000.0 });
        let what = verb(job.op, job.smooth);
        self.boolean.said = Some((Instant::now(), format!("{what}: {} triangles now", short_count(tris))));
        self.boolean.seam = None;
    }

    /// The controls, in the menu and in the panel.
    fn boolean_rows(&mut self, ui: &mut egui::Ui) {
        self.boolean.shown = true;
        let others = self.others();
        if others.is_empty() {
            ui.label(RichText::new("A boolean needs two objects.").color(pal().text_2));
            ui.label(RichText::new("Add another with Import or Duplicate in the Objects panel.").color(pal().text_3));
            return;
        }
        self.boolean_prepare();
        ui.set_min_width(300.0);
        let first = self.objs.current().name.clone();
        let second_name = others.iter().find(|o| Some(o.1) == self.boolean.second).map(|o| o.2.clone()).unwrap_or_default();
        ui.horizontal(|ui| {
            ui.label(RichText::new("First").color(pal().text_2));
            ui.label(RichText::new(&first).font(theme::medium(13.0)).color(pal().text)).on_hover_text("The object in hand: the result is made in its place, in its own space");
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new("Second").color(pal().text_2));
            egui::ComboBox::from_id_salt("boolean second").selected_text(second_name.clone()).show_ui(ui, |ui| {
                for (_, id, name) in &others {
                    ui.selectable_value(&mut self.boolean.second, Some(*id), name);
                }
            });
        });
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            for o in Op::ALL {
                ui.selectable_value(&mut self.boolean.op, o, o.name()).on_hover_text(o.tip());
            }
        });
        ui.label(RichText::new(match self.boolean.op {
            Op::Join => format!("{first} and {second_name} as one"),
            Op::Subtract => format!("{second_name} taken out of {first}"),
            Op::Intersect => format!("Only where {first} and {second_name} both are"),
        }).color(pal().text_3));
        ui.separator();
        ui.checkbox(&mut self.boolean.smooth, "Smooth blend").on_hover_text("Melts the seam into a rounded fillet, and rebuilds the result as an even mesh of voxels. Without it the seam is a sharp edge between the two, cut exactly through the triangles");
        if self.boolean.smooth {
            let width = self.mesh.bounds().radius() * 2.0;
            // The blend can only be so many voxels wide (`blend::MAX_BLEND`); a wider one wants bigger voxels.
            let widest = (width * 0.3).min(blend::MAX_BLEND * self.boolean.size);
            let narrowest = (width * 0.002).min(widest * 0.5);
            self.boolean.radius = self.boolean.radius.clamp(narrowest, widest);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Radius").color(pal().text_2));
                let r = ui.add(egui::Slider::new(&mut self.boolean.radius, narrowest..=widest).logarithmic(true).show_value(false)).on_hover_text("How far from the seam the two melt together; the band on the clay shows it as you move this. It can be up to eight voxels wide, so bigger voxels give a wider blend");
                if r.changed() {
                    self.boolean.chosen.0 = true;
                }
                ui.label(RichText::new(size_text(self.boolean.radius)).font(theme::mono(12.0)).color(pal().text));
            });
            let (finest, widest) = self.boolean_size_range();
            ui.horizontal(|ui| {
                ui.label(RichText::new("Voxel").color(pal().text_2));
                let r = ui.add(egui::Slider::new(&mut self.boolean.size, finest..=widest).logarithmic(true).show_value(false)).on_hover_text("The blend is rebuilt from cells this big: smaller is finer, and takes longer");
                if r.changed() {
                    self.boolean.chosen.1 = true;
                }
                ui.label(RichText::new(size_text(self.boolean.size)).font(theme::mono(12.0)).color(pal().text));
            });
            let (_, a, b) = self.boolean.areas.unwrap_or_default();
            ui.label(RichText::new(format!("About {} triangles", short_count(remesh::estimate_tris(a + b, self.boolean.size)))).color(pal().text_3));
        } else {
            ui.label(RichText::new("Exact: the seam is cut through the triangles, so the rest of both stays as it is").color(pal().text_3));
        }
        ui.checkbox(&mut self.boolean.keep, "Keep the second object").on_hover_text("Leaves the second as an object of its own (hide it to see the result). Otherwise it is used up, and undo brings it back");
        if let Some(m) = &self.mesh.multi {
            ui.label(RichText::new(format!("Drops the {} subdivision levels of {first} (undo brings them back)", m.top() + 1)).color(pal().text_3));
        }
        if !self.mesh.mask.is_empty() {
            ui.label(RichText::new("Keeps the mask, face sets and hidden parts").color(pal().text_3));
        }
        ui.add_space(4.0);
        let can = self.can_boolean();
        let label = verb(self.boolean.op, self.boolean.smooth);
        let button = ui.add_enabled(can.is_ok(), egui::Button::new(label));
        let button = match can {
            Ok(()) => button.on_hover_text("One undo step"),
            Err(why) => button.on_disabled_hover_text(why),
        };
        if button.clicked() {
            self.boolean_ask(&ui.ctx().clone());
            ui.close();
        }
    }

    /// The **Boolean** menu in the top bar.
    pub(super) fn boolean_menu(&mut self, ui: &mut egui::Ui) {
        let menu = ui.menu(if self.boolean.busy() { "Boolean \u{2022}" } else { "Boolean" }, |ui| {
            self.boolean_rows(ui);
            if !self.others().is_empty() && ui.button("Keep this panel open").clicked() {
                self.boolean.open = true;
                ui.close();
            }
        });
        menu.response.on_hover_text("Join, subtract or intersect the object in hand with another, exactly or with a smooth blend");
    }

    /// The pill over the view while it works, the line that says what it did, and the question about levels.
    fn boolean_ui(&mut self, ctx: &Context) {
        let p = pal();
        let (pill_id, said_id) = *self.boolean.ids.get_or_insert_with(|| (egui::Id::unique("boolean pill"), egui::Id::unique("boolean said")));
        let frame = || egui::Frame::new().fill(p.panel).stroke(egui::Stroke::new(1.0, p.panel_line)).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8));
        if let Some(j) = &self.boolean.job {
            let text = format!("{}: {:.0}%", verb(j.op, j.smooth), j.progress.get() * 100.0);
            let mut stop = false;
            crate::layout::note(ctx, egui::Area::new(pill_id), -84.0).show(ctx, |ui| {
                frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(egui::Label::new(RichText::new(text).font(theme::medium(13.0)).color(p.text)).extend());
                        stop = ui.button("Cancel").on_hover_text("Stop, and keep both as they are").clicked();
                    });
                });
            });
            if stop {
                self.boolean.cancel();
            }
        } else if let Some((at, text)) = &self.boolean.said {
            if at.elapsed() > Duration::from_secs(8) {
                self.boolean.said = None;
            } else {
                let text = text.clone();
                crate::layout::note(ctx, egui::Area::new(said_id), -84.0).interactable(false).show(ctx, |ui| {
                    frame().show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(text).font(theme::medium(13.0)).color(p.text)).extend());
                    });
                });
                ctx.request_repaint_after(Duration::from_millis(500));
            }
        }
        if self.boolean.confirm {
            let levels = self.mesh.multi.as_ref().map_or(0, |m| m.top() + 1);
            let mut answer = None;
            crate::modal::Modal::new("This drops the levels").show(ctx, |ui| {
                ui.label(format!("The object in hand has {levels} subdivision levels. A boolean makes a new mesh, so the levels go and what's on screen is all that's left."));
                ui.label(RichText::new("Undo brings them back.").color(p.text_2));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button(verb(self.boolean.op, self.boolean.smooth)).clicked() {
                        answer = Some(true);
                    }
                    if ui.button("Keep the levels").clicked() {
                        answer = Some(false);
                    }
                });
            });
            match answer {
                Some(true) => {
                    self.boolean_start(ctx);
                }
                Some(false) => self.boolean.confirm = false,
                None => {}
            }
        }
    }

    // -- the seam on the surface ---------------------------------------------------------------------------------------------------

    fn seam_key(&self) -> Option<Key> {
        let j = self.second_index()?;
        let (second, slot) = (&self.objs.list[j], self.objs.list[j].parked.as_ref()?);
        let (a, b) = (self.object.to_cols_array(), second.transform.to_cols_array());
        let mut moved = [0u32; 24];
        for (k, v) in a.iter().chain(b.iter()).enumerate() {
            moved[k] = v.to_bits();
        }
        Some(Key { first: self.objs.current().id, second: second.id, steps: (self.history.newest(), slot.history.newest()), sizes: (self.mesh.tris.len(), slot.mesh.tris.len()), moved })
    }

    /// Keeps the seam worked out for what's picked while the panel shows, and takes the answer when it comes.
    fn boolean_seam_frame(&mut self, ctx: &Context) {
        if !self.boolean.shown || self.boolean.busy() {
            return;
        }
        let Some(key) = self.seam_key() else { return };
        if let Some(s) = &mut self.boolean.seam
            && let Some((rx, _)) = &s.rx
        {
            match rx.try_recv() {
                Ok(lines) => {
                    s.lines = lines.unwrap_or_default();
                    s.rx = None;
                    ctx.request_repaint();
                }
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
                Err(TryRecvError::Disconnected) => s.rx = None,
            }
        }
        if self.boolean.seam.as_ref().is_some_and(|s| s.key == key) {
            return;
        }
        if let Some(s) = self.boolean.seam.take()
            && let Some((_, c)) = s.rx
        {
            c.store(true, Ordering::Relaxed);
        }
        let Some(j) = self.second_index() else { return };
        let (pos, tris) = (self.mesh.pos.clone(), self.mesh.tris.clone());
        let (b_pos, b_tris) = {
            let m = &self.objs.list[j].parked.as_ref().expect("checked").mesh;
            (m.pos.clone(), m.tris.clone())
        };
        let to_first: Affine3A = self.object.inverse() * self.objs.list[j].transform;
        let cancel = Arc::new(AtomicBool::new(false));
        let (c, ctx2) = (cancel.clone(), ctx.clone());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pool().install(|| {
                    let (bp, bt) = boolean::into_frame(&b_pos, &b_tris, to_first);
                    let say = |_: f32| {};
                    let a = Input { pos: &pos, tris: &tris, mask: &[], hidden: &[], sets: &[] };
                    boolean::seam_of(&a, &bp, &bt, &Ctl { say: &say, cancel: &c }).ok().map(|s| chain(&s))
                })
            }));
            let _ = tx.send(result.ok().flatten());
            ctx2.request_repaint();
        });
        self.boolean.seam = Some(Seam { key, lines: Vec::new(), rx: Some((rx, cancel)) });
    }

    /// The seam, as a line on the surface, and (for a blend) a band as wide as the radius round it.
    pub(super) fn boolean_paint(&self, painter: &egui::Painter, rect: egui::Rect) {
        let Some(seam) = self.boolean.seam.as_ref().filter(|_| self.boolean.shown || self.boolean.open) else { return };
        if seam.lines.is_empty() {
            return;
        }
        let cam = self.ocam();
        let aspect = rect.width() / rect.height().max(1.0);
        let view = cam.view();
        let clip = cam.projection(aspect) * view;
        let project = |p: Vec3| -> Option<egui::Pos2> {
            let c = clip * p.extend(1.0);
            (c.w > 1e-4).then(|| egui::pos2(rect.min.x + (c.x / c.w + 1.0) * 0.5 * rect.width(), rect.min.y + (1.0 - c.y / c.w) * 0.5 * rect.height()))
        };
        // How many pixels the radius is across, where the seam is: the span of a camera-right step of that length at the seam's first point.
        let px_of = |p: Vec3, r: f32| -> f32 {
            let right = view.inverse().transform_vector3(Vec3::X).normalize_or_zero();
            match (project(p), project(p + right * r)) {
                (Some(a), Some(b)) => (a - b).length(),
                _ => 0.0,
            }
        };
        let p = pal();
        let painter = painter.with_clip_rect(rect);
        let band = self.boolean.smooth;
        for line in &seam.lines {
            let pts: Vec<egui::Pos2> = line.iter().filter_map(|&v| project(v)).collect();
            if pts.len() < 2 {
                continue;
            }
            if band {
                let w = px_of(line[line.len() / 2], self.boolean.radius * 2.0).clamp(2.0, 400.0);
                painter.add(egui::epaint::PathShape::line(pts.clone(), egui::Stroke::new(w, egui::Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), 64))));
            }
            painter.add(egui::epaint::PathShape::line(pts, egui::Stroke::new(2.0, p.accent)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_that_share_ends_join_into_lines_and_a_ring_comes_back_round() {
        let p = |x: f32| Vec3::new(x, 0.0, 0.0);
        // 0-1-2 in a line, given out of order and facing different ways, then a separate triangle's ring.
        let lines = chain(&[[p(1.0), p(2.0)], [p(0.0), p(1.0)], [p(5.0), p(6.0)], [p(6.0), p(7.0)], [p(7.0), p(5.0)]]);
        assert_eq!(lines.len(), 2);
        let long = lines.iter().find(|l| l.len() == 3).expect("the line of three points");
        assert!(long.first() == Some(&p(0.0)) && long.last() == Some(&p(2.0)) || long.first() == Some(&p(2.0)) && long.last() == Some(&p(0.0)));
        let ring = lines.iter().find(|l| l.len() == 4).expect("the ring, closed on its first point");
        assert_eq!(ring.first(), ring.last());
    }
}
