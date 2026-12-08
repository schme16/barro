//! The window's side of Umber (`umber.rs`): **File > Send to Umber** and **File > Bring back from Umber**.
//!
//! Painting lives in Umber, not here. Send writes the model in hand as a glTF with UVs (its own if it is painted already, or an unwrap made here if it has none)
//! into a hand-off folder and opens it in Umber; the whole sculpt goes, or a lighter copy to paint on (a model of millions of triangles paints no better than
//! one of fifty thousand). When Umber writes a painted glTF into that folder, a line at the bottom of the window offers it, and **Bring back** lays its maps on the
//! sculpt as its painting (`skin.rs`), the way a model that opened painted has one.
//!
//! The painting comes home by where each triangle sits, not by number (`transfer.rs`), so it doesn't matter that Umber splits points along its seams, or that
//! the copy it painted had far fewer triangles than the sculpt: each of the sculpt's triangles takes its UVs from the nearest triangle of Umber's model. The
//! sculpt itself is never touched, and the step undoes.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant, SystemTime};

use egui::{Context, RichText};
use glam::Vec3;

use super::BarroApp;
use super::levels::{pool, short_count};
use crate::history::MeshData;
use crate::io::Progress;
use crate::remesh::{Ctl, Stop};
use crate::skin::{Painting, Skin};
use crate::theme::{self, pal};
use crate::umber::{Handoff, Stamp};

/// What the dialog asks.
struct Dialog {
    /// A lighter copy to paint on, rather than the whole sculpt.
    copy: bool,
    /// How many triangles the copy has.
    target: usize,
    /// Unwrap the model here (it has no UVs).
    unwrap: bool,
    /// Send the sculpt layers as morph targets on the clay under them, rather than the model as it shows (off to start, so Umber paints what Barro shows).
    morphs: bool,
    /// Where Umber is, as found when the dialog opened.
    exe: Option<PathBuf>,
    /// What came of a send, once it has gone.
    said: Option<String>,
}

/// A send under way on a worker.
struct SendJob {
    progress: Progress,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Result<Written, Stop>>,
    started: Instant,
    /// What it is doing, for the line over the view.
    what: &'static str,
}

/// What a finished send says.
struct Written {
    handoff: Handoff,
    tris: usize,
    from: usize,
    charts: Option<usize>,
    painted: bool,
    at: SystemTime,
}

/// What Barro keeps of a send while the painting goes on in Umber.
struct Active {
    handoff: Handoff,
    /// The object it was sent from (objects are never renumbered in a session).
    object: u64,
    at: SystemTime,
    /// The model as it was sent, and its triangles: the painting is laid on this surface again if the triangles are still these.
    pos: Arc<Vec<Vec3>>,
    tris: Arc<Vec<[u32; 3]>>,
}

/// A painting brought home, ready to put on the model.
struct Brought {
    skin: Skin,
    tris: Arc<Vec<[u32; 3]>>,
    object: u64,
    name: String,
    file_tris: usize,
    materials: usize,
}

struct BringJob {
    rx: Receiver<Result<Brought, String>>,
    started: Instant,
    file: PathBuf,
}

#[derive(Default)]
pub struct Umber {
    dialog: Option<Dialog>,
    send: Option<SendJob>,
    active: Option<Active>,
    bring: Option<BringJob>,
    /// A painted file found in the hand-off folder, offered at the bottom of the window.
    offered: Option<(PathBuf, Stamp)>,
    /// One that was offered and put off: not offered again unless it changes.
    put_off: Option<(PathBuf, Stamp)>,
    last_look: Option<Instant>,
    /// A file dialog for **Bring back from Umber** is open.
    picking: Option<Receiver<Option<PathBuf>>>,
    /// Waiting for the chosen Umber program to be picked.
    choosing: Option<Receiver<Option<PathBuf>>>,
    /// The ids of the two lines over the view (made once).
    ids: Option<(egui::Id, egui::Id)>,
}

impl Umber {
    pub fn busy(&self) -> bool {
        self.send.is_some() || self.bring.is_some()
    }
}

/// The triangles that are really there (dynamic topology leaves empty slots), with their points renumbered, and the painting's corners cut down to match.
fn live(pos: &[Vec3], tris: &[[u32; 3]], paint: Option<&Painting>) -> (Vec<Vec3>, Vec<[u32; 3]>, Option<Painting>) {
    let keep: Vec<usize> = (0..tris.len()).filter(|&t| !crate::mesh::is_blank(tris[t])).collect();
    let mut out_tris: Vec<[u32; 3]> = keep.iter().map(|&t| tris[t]).collect();
    let mut out_pos = pos.to_vec();
    crate::io::print::compact(&mut out_pos, &mut out_tris);
    let paint = paint.filter(|p| p.uv.len() == tris.len() * 3).map(|p| {
        let uv = keep.iter().flat_map(|&t| p.uv[t * 3..t * 3 + 3].iter().copied()).collect();
        let mat = if p.mat.is_empty() { Vec::new() } else { keep.iter().map(|&t| p.mat[t]).collect() };
        Painting { uv: Arc::new(uv), mat: Arc::new(mat), source: p.source.clone() }
    });
    (out_pos, out_tris, paint)
}

impl BarroApp {
    /// **Send to Umber**: opens the dialog for the object in hand.
    pub(super) fn umber_open_dialog(&mut self) {
        let n = self.mesh.tris.len();
        let painted = self.mesh.skin().is_some();
        let exe = crate::umber::find(crate::umber::chosen().as_deref());
        // A sculpt of a few hundred thousand triangles paints as well on fifty thousand, and Umber is quicker on them.
        let copy = n > 150_000;
        self.umber.dialog = Some(Dialog { copy, target: 50_000.min(n.max(1000)), unwrap: !painted, morphs: false, exe, said: None });
    }

    /// Once a frame: the dialog, a send's progress, a finished send or bring back, the watch on the hand-off folder and the line that offers what it finds.
    pub(super) fn umber_frame(&mut self, ctx: &Context) {
        self.umber_take_send(ctx);
        self.umber_take_bring(ctx);
        self.umber_watch(ctx);
        self.umber_dialog(ctx);
        self.umber_lines(ctx);
        if let Some(rx) = &self.umber.picking {
            match rx.try_recv() {
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(200)),
                Err(TryRecvError::Disconnected) => self.umber.picking = None,
                Ok(path) => {
                    self.umber.picking = None;
                    if let Some(p) = path {
                        self.umber_bring_start(ctx, p);
                    }
                }
            }
        }
        if let Some(rx) = &self.umber.choosing {
            match rx.try_recv() {
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(200)),
                Err(TryRecvError::Disconnected) => self.umber.choosing = None,
                Ok(path) => {
                    self.umber.choosing = None;
                    if let (Some(p), Some(d)) = (path, &mut self.umber.dialog) {
                        crate::umber::choose(&p);
                        d.exe = Some(p);
                    }
                }
            }
        }
    }

    fn umber_can_send(&self) -> Result<(), &'static str> {
        if let Some(why) = self.objs.why_not() {
            return Err(why);
        }
        if self.swapping() || self.history.busy() || self.umber.busy() || self.active.is_some() {
            return Err("Wait for what's under way to finish");
        }
        if self.mesh.tris.len() < 4 {
            return Err("There is no model to send");
        }
        Ok(())
    }

    fn umber_start_send(&mut self, ctx: &Context) {
        let Some(d) = &self.umber.dialog else { return };
        let (copy, target, unwrap, morphs) = (d.copy, d.target, d.unwrap, d.morphs);
        let Some(root) = crate::umber::root() else {
            self.files.problem = Some("Barro has no folder for settings here, so it has nowhere to leave the model for Umber.".into());
            return;
        };
        let name = self.objs.current().name.clone();
        let object = self.objs.current().id;
        let handoff = Handoff::new(&root, &name);
        // The model as it stands, for the worker and for putting the painting back on afterwards.
        let pos = Arc::new(self.mesh.pos.clone());
        let tris = self.mesh.tris.clone();
        let paint = self.mesh.skin().map(|s| s.painting());
        // The sculpt layers, to go as morph targets on a send of the whole sculpt: the numbers are copied here and carried to the world on the worker (`io/morph.rs`).
        let layers = if copy || !morphs { None } else { crate::io::morph::Source::of_mesh(&self.mesh) };
        let (progress, cancel) = (Progress::default(), Arc::new(AtomicBool::new(false)));
        let (p, c, ctx2) = (progress.clone(), cancel.clone(), ctx.clone());
        let (tx, rx) = channel();
        let h = handoff.clone();
        let (pos2, tris2) = (pos.clone(), tris.clone());
        std::thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pool().install(|| write_for_umber(&h, &pos2, &tris2, paint.as_ref(), layers.as_ref(), copy.then_some(target), unwrap, &p, &c, &ctx2))
            }));
            let done = done.unwrap_or_else(|_| Err(Stop::Failed("something went wrong inside Barro while doing this".to_string())));
            let _ = tx.send(done);
            ctx2.request_repaint();
        });
        let at = SystemTime::now();
        self.umber.active = Some(Active { handoff, object, at, pos, tris });
        self.umber.offered = None;
        self.umber.put_off = None;
        self.umber.send = Some(SendJob { progress, cancel, rx, started: Instant::now(), what: if copy { "Making a lighter copy" } else { "Writing the model" } });
    }

    fn umber_take_send(&mut self, ctx: &Context) {
        let Some(job) = &self.umber.send else { return };
        match job.rx.try_recv() {
            Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
            Err(TryRecvError::Disconnected) => self.umber.send = None,
            Ok(result) => {
                let job = self.umber.send.take().unwrap();
                match result {
                    Err(Stop::Cancelled) => self.umber.active = None,
                    Err(Stop::Failed(why)) => {
                        self.umber.active = None;
                        self.files.problem = Some(format!("Couldn't send this to Umber: {why}"));
                    }
                    Ok(w) => {
                        if let Some(a) = &mut self.umber.active {
                            // The file is written now: what comes after it in the folder is Umber's.
                            a.at = w.at;
                        }
                        let exe = crate::umber::find(crate::umber::chosen().as_deref());
                        let opened = match &exe {
                            Some(exe) => crate::umber::launch(exe, &w.handoff.sent, &w.handoff.painted).map_err(|e| format!("{e:#}")),
                            None => Err("Umber isn't set up here".to_string()),
                        };
                        let mut say = format!("Sent {} triangles to Umber in {:.1} s", short_count(w.tris), job.started.elapsed().as_secs_f32());
                        if w.from != w.tris {
                            say += &format!(", a lighter copy of {}", short_count(w.from));
                        }
                        if let Some(c) = w.charts {
                            say += &format!(", unwrapped into {c} {}", if c == 1 { "chart" } else { "charts" });
                        }
                        if w.painted {
                            say += ", with its painting";
                        }
                        let tail = match opened {
                            Ok(()) => "Umber is opening it. Paint, then export from Umber into the hand-off folder and Barro offers the painting back.".to_string(),
                            Err(why) => format!("It wasn't opened ({why}): open {} in Umber yourself.", w.handoff.sent.display()),
                        };
                        match &mut self.umber.dialog {
                            Some(d) => d.said = Some(format!("{say}.\n\n{tail}")),
                            None => self.files.say(say),
                        }
                    }
                }
            }
        }
    }

    /// Before a step that builds new triangles: is the sculpt still the surface that was sent to Umber (the same triangles, and no point moved by more than
    /// two thousandths of its size)? If it is, the painting can follow the clay onto the new triangles (`umber_follow`); if it has moved, what Umber painted is
    /// no longer a surface Barro has, and bringing the painting back lays it on the sculpt as it stands.
    pub(super) fn umber_surface_kept(&self) -> bool {
        let Some(a) = &self.umber.active else { return false };
        if a.object != self.objs.current().id || a.pos.len() != self.mesh.pos.len() || !(Arc::ptr_eq(&a.tris, &self.mesh.tris) || *a.tris == *self.mesh.tris) {
            return false;
        }
        let (lo, hi) = a.pos.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(lo, hi), p| (lo.min(*p), hi.max(*p)));
        let slack = (hi - lo).length() * 0.002;
        a.pos.iter().zip(self.mesh.pos.iter()).all(|(p, q)| p.distance_squared(*q) <= slack * slack)
    }

    /// After that step: the surface Umber painted is now this mesh's, so strokes from here on move the painting with the clay, as they did before the step.
    pub(super) fn umber_follow(&mut self) {
        let (pos, tris) = (Arc::new(self.mesh.pos.clone()), self.mesh.tris.clone());
        if let Some(a) = &mut self.umber.active {
            (a.pos, a.tris) = (pos, tris);
        }
    }

    /// Once a second while a hand-off is on: has Umber written a painted model into its folder?
    fn umber_watch(&mut self, ctx: &Context) {
        let Some(a) = &self.umber.active else { return };
        if self.umber.send.is_some() {
            return;
        }
        ctx.request_repaint_after(Duration::from_secs(1));
        if self.umber.last_look.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return;
        }
        self.umber.last_look = Some(Instant::now());
        let skip = self.umber.put_off.as_ref().map(|(p, s)| (p.as_path(), *s));
        let found = crate::umber::painted_since(&a.handoff, a.at, SystemTime::now(), skip);
        if found.as_ref().map(|f| &f.0) != self.umber.offered.as_ref().map(|f| &f.0) || found.as_ref().map(|f| f.1) != self.umber.offered.as_ref().map(|f| f.1) {
            self.umber.offered = found;
        }
    }

    /// **Bring back from Umber**: the file Umber wrote if one was found, or one to pick.
    pub(super) fn umber_bring_menu(&mut self, ctx: &Context) {
        if let Some((path, _)) = self.umber.offered.clone() {
            self.umber_bring_start(ctx, path);
            return;
        }
        let dir = self.umber.active.as_ref().map(|a| a.handoff.folder.clone()).or_else(crate::umber::root);
        let (tx, rx) = channel();
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let mut d = crate::dialog::file().set_title("Bring back a model painted in Umber").add_filter("glTF", &["glb", "gltf"]);
            if let Some(dir) = dir.filter(|d| d.is_dir()) {
                d = d.set_directory(dir);
            }
            let _ = tx.send(d.pick_file());
            ctx2.request_repaint();
        });
        self.umber.picking = Some(rx);
    }

    fn umber_bring_start(&mut self, ctx: &Context, file: PathBuf) {
        if let Err(why) = self.umber_can_send() {
            self.files.say(why);
            return;
        }
        let object = self.objs.current().id;
        let name = self.objs.current().name.clone();
        let tris = self.mesh.tris.clone();
        // The surface the painting is laid on: the sculpt as it was sent while its triangles are still those (so sculpting since doesn't move the painting
        // off its place), and as it stands now otherwise.
        let pos: Arc<Vec<Vec3>> = match &self.umber.active {
            Some(a) if a.object == object && (Arc::ptr_eq(&a.tris, &tris) || *a.tris == *tris) && a.pos.len() == self.mesh.pos.len() => a.pos.clone(),
            _ => Arc::new(self.mesh.pos.clone()),
        };
        let (tx, rx) = channel();
        let (ctx2, path) = (ctx.clone(), file.clone());
        std::thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pool().install(|| bring_home(&path, &pos, tris, object, name))));
            let done = done.unwrap_or_else(|_| Err("something went wrong inside Barro while doing this".to_string()));
            let _ = tx.send(done);
            ctx2.request_repaint();
        });
        // Taken up, so it isn't offered again unless Umber writes it again.
        self.umber.put_off = crate::umber::stamp(&file).map(|s| (file.clone(), s));
        self.umber.offered = None;
        self.umber.bring = Some(BringJob { rx, started: Instant::now(), file });
    }

    fn umber_take_bring(&mut self, ctx: &Context) {
        let Some(job) = &self.umber.bring else { return };
        match job.rx.try_recv() {
            Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
            Err(TryRecvError::Disconnected) => self.umber.bring = None,
            Ok(result) => {
                let job = self.umber.bring.take().unwrap();
                match result {
                    Err(why) => self.files.problem = Some(format!("Couldn't bring {} back from Umber: {why}\n\nThe model is as it was.", job.file.display())),
                    Ok(b) => {
                        if self.objs.current().id != b.object || !Arc::ptr_eq(&b.tris, &self.mesh.tris) {
                            self.files.problem = Some("The model changed while the painting was being laid on it (a different object, or new triangles), so it is as it was. Bring it back again.".into());
                            return;
                        }
                        let before = MeshData::of(&self.mesh);
                        self.mesh.skin = Some(Arc::new(b.skin));
                        let after = MeshData::of(&self.mesh);
                        self.history.push_topology(before, after);
                        self.history.label("Bring back from Umber");
                        self.files.changed();
                        self.view.look = crate::view::Look::Painted;
                        self.files.say(format!(
                            "Brought {} back from Umber: {} {} laid on {} triangles, from a model of {}. Undo takes it off",
                            b.name,
                            b.materials,
                            if b.materials == 1 { "material" } else { "materials" },
                            short_count(self.mesh.tris.len()),
                            short_count(b.file_tris)
                        ));
                    }
                }
            }
        }
    }

    /// The dialog, and the line over the view while a send or a bring back works.
    fn umber_dialog(&mut self, ctx: &Context) {
        let Some(mut d) = self.umber.dialog.take() else { return };
        let p = pal();
        let n = self.mesh.tris.len();
        let painted = self.mesh.skin().is_some();
        let layers = crate::sculptlayers::stack(&self.mesh).is_some_and(|s| !s.list.is_empty());
        let can = self.umber_can_send();
        let mut close = false;
        let mut send = false;
        let mut stop = false;
        let mut choose = false;
        crate::modal::Modal::new("Send to Umber").show(ctx, |ui| {
            ui.set_max_width(400.0);
            if let Some(job) = &self.umber.send {
                ui.label(format!("{}: {:.0}%", job.what, job.progress.get() * 100.0));
                ui.add(egui::ProgressBar::new(job.progress.get()));
                stop = ui.button("Stop").clicked();
                return;
            }
            if let Some(said) = &d.said {
                ui.label(said);
                ui.add_space(6.0);
                close = ui.button("Done").clicked();
                return;
            }
            ui.label("Umber paints. This opens the model there with UVs, and when you export it from Umber, Barro offers the painting back to lay on your sculpt.");
            ui.add_space(6.0);
            ui.label(RichText::new("What to send").color(p.text_2));
            ui.radio_value(&mut d.copy, false, format!("The whole sculpt ({} triangles)", short_count(n)));
            ui.horizontal(|ui| {
                ui.radio_value(&mut d.copy, true, "A lighter copy to paint on");
                ui.add_enabled(d.copy, egui::DragValue::new(&mut d.target).range(1000.min(n.max(1))..=n.max(1)).speed((n as f32 / 400.0).max(1.0)).custom_formatter(|n, _| short_count(n as usize)).custom_parser(super::decimate::count_from));
                ui.label(RichText::new("triangles").color(p.text_2));
            })
            .response
            .on_hover_text("Painting is as good on fifty thousand triangles as on five million, and Umber is quicker. The painting comes back to the whole sculpt by where each triangle sits");
            ui.add_space(4.0);
            if layers && !d.copy {
                ui.checkbox(&mut d.morphs, "Send its sculpt layers as blend shapes").on_hover_text("Each layer goes as a morph target (a smile, a blink), which Umber keeps through to its export, so the game model has them. Umber then paints the clay under the layers, not the model as it shows here. Off, the model goes as it shows, with no morph targets; a lighter copy is always as it shows");
                ui.add_space(4.0);
            }
            if painted {
                ui.label(RichText::new("It is painted already: its UVs and maps go with it.").color(p.text_2));
            } else {
                ui.checkbox(&mut d.unwrap, "Unwrap it first").on_hover_text("Umber paints on UVs and wants them before it can export. This lays the surface out in flat patches that face one way, all at one scale. Umber's own unwrap, with seams you choose, does better where the model is worth the care: untick this and unwrap it there");
            }
            ui.add_space(4.0);
            match &d.exe {
                Some(exe) => ui.label(RichText::new(format!("Umber: {}", exe.display())).color(p.text_2)),
                None => ui.label(RichText::new("Barro doesn't know where Umber is.").color(p.text_2)),
            };
            if ui.small_button(if d.exe.is_some() { "Choose another Umber..." } else { "Find Umber..." }).clicked() {
                choose = true;
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let go = ui.add_enabled(can.is_ok(), egui::Button::new("Send to Umber"));
                let go = match can {
                    Ok(()) => go.on_hover_text("Write the model and open it in Umber"),
                    Err(why) => go.on_disabled_hover_text(why),
                };
                send = go.clicked();
                close = ui.button("Cancel").clicked();
            });
        });
        if stop {
            if let Some(j) = &self.umber.send {
                j.cancel.store(true, Ordering::Relaxed);
            }
        }
        if choose && self.umber.choosing.is_none() {
            let (tx, rx) = channel();
            let ctx2 = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(crate::dialog::file().set_title("Where is Umber?").pick_file());
                ctx2.request_repaint();
            });
            self.umber.choosing = Some(rx);
        }
        if !close {
            self.umber.dialog = Some(d);
        }
        if send {
            self.umber_start_send(ctx);
        }
    }

    /// The line at the bottom of the window: what Umber has painted, and whether it is being laid on.
    fn umber_lines(&mut self, ctx: &Context) {
        let p = pal();
        let frame = || egui::Frame::new().fill(p.panel).stroke(egui::Stroke::new(1.0, p.panel_line)).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8));
        let (bring_id, offer_id) = *self.umber.ids.get_or_insert_with(|| (egui::Id::unique("umber bring"), egui::Id::unique("umber offer")));
        if let Some(job) = &self.umber.bring {
            let text = format!("Laying Umber's painting on the model... {:.0} s", job.started.elapsed().as_secs_f32());
            crate::layout::note(ctx, egui::Area::new(bring_id), -84.0).interactable(false).show(ctx, |ui| {
                frame().show(ui, |ui| ui.add(egui::Label::new(RichText::new(text).font(theme::medium(13.0)).color(p.text)).extend()));
            });
            ctx.request_repaint_after(Duration::from_millis(250));
            return;
        }
        if self.umber.dialog.is_some() {
            return;
        }
        let Some((path, stamp)) = self.umber.offered.clone() else { return };
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (mut take, mut later) = (false, false);
        crate::layout::note(ctx, egui::Area::new(offer_id), -84.0).show(ctx, |ui| {
            frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(RichText::new(format!("Umber painted {name}")).font(theme::medium(13.0)).color(p.text)).extend());
                    take = ui.button("Bring it back").on_hover_text("Lay its maps on the sculpt as its painting. Undo takes them off").clicked();
                    later = ui.button("Not now").on_hover_text("Leave it; it's offered again if Umber writes it again").clicked();
                });
            });
        });
        if take {
            self.umber_bring_start(ctx, path);
        } else if later {
            self.umber.put_off = Some((path, stamp));
            self.umber.offered = None;
        }
    }

    /// The two **File** menu entries.
    pub(super) fn umber_menu(&mut self, ui: &mut egui::Ui, idle: bool) {
        let ctx = ui.ctx().clone();
        if ui.add_enabled(idle && !self.umber.busy(), egui::Button::new("Send to Umber...")).on_hover_text("Open this model in Umber to paint it, with UVs. The painting comes back here when you export it from Umber").clicked() {
            self.umber_open_dialog();
            ui.close();
        }
        let tip = if self.umber.offered.is_some() { "Umber has written a painted model: lay its maps on this sculpt as its painting" } else { "Pick a model painted in Umber and lay its maps on this sculpt as its painting" };
        if ui.add_enabled(idle && !self.umber.busy() && self.umber.picking.is_none(), egui::Button::new("Bring back from Umber...")).on_hover_text(tip).clicked() {
            self.umber_bring_menu(&ctx);
            ui.close();
        }
    }
}

/// The sculpt layers as morph targets for a send: the clay under the layers (the points the file's `POSITION` holds) and the targets, each a delta for every
/// one of those points but the ones no live triangle uses (which `live` drops, so the deltas go with them). `None` when there are no layers, or they don't fit
/// the points. Like the export's (`io::print`), and carried to the world here on the worker.
fn morph_targets(layers: Option<&crate::io::morph::Source>, pos: &[Vec3], tris: &[[u32; 3]]) -> Option<(Vec<Vec3>, Vec<crate::io::morph::Target>)> {
    let m = layers?.morphs();
    if m.targets.is_empty() || m.base.len() != pos.len() {
        return None;
    }
    let mut used = vec![false; pos.len()];
    for t in tris.iter().filter(|t| !crate::mesh::is_blank(**t)) {
        for &c in t {
            used[c as usize] = true;
        }
    }
    let targets = m.targets.into_iter().map(|t| crate::io::morph::Target { delta: t.delta.iter().zip(&used).filter(|(_, u)| **u).map(|(d, _)| *d).collect(), ..t }).collect();
    Some((m.base, targets))
}

/// The worker for **Send to Umber**: the model as a glTF in the hand-off folder. Takes a lighter copy first if asked, and unwraps a model that has no UVs.
#[allow(clippy::too_many_arguments)]
fn write_for_umber(h: &Handoff, pos: &[Vec3], tris: &[[u32; 3]], paint: Option<&Painting>, layers: Option<&crate::io::morph::Source>, copy: Option<usize>, unwrap: bool, progress: &Progress, cancel: &AtomicBool, ctx: &Context) -> Result<Written, Stop> {
    let failed = |e: anyhow::Error| Stop::Failed(format!("{e:#}"));
    // The layers as morph targets sit on the clay under them, which is then the surface that goes: with none, it is the model as it shows.
    let mut targets = Vec::new();
    let base: Option<Vec<Vec3>> = morph_targets(layers.filter(|_| copy.is_none()), pos, tris).map(|(b, t)| {
        targets = t;
        b
    });
    let (pos, tris, paint) = live(base.as_deref().unwrap_or(pos), tris, paint);
    let from = tris.len();
    let say = |f: f32| {
        progress.set(f * 0.8);
        ctx.request_repaint();
    };
    let (pos, tris, paint) = match copy.filter(|&k| k < tris.len()) {
        Some(k) => {
            let (cp, ct) = crate::decimate::decimate_copy(&pos, &tris, &crate::decimate::Options { target: crate::decimate::Target::Tris(k), ..Default::default() }, &Ctl { say: &say, cancel })?;
            // A painted model's maps are the same ones: only where each corner is on them is read again.
            let laid = paint.map(|p| {
                let l = crate::transfer::lay_over(&pos, &tris, &p.uv, &p.mat, &cp, &ct);
                Painting { uv: Arc::new(l.uv), mat: Arc::new(l.mat), source: p.source.clone() }
            });
            (cp, ct, laid)
        }
        None => (pos, tris, paint),
    };
    if cancel.load(Ordering::Relaxed) {
        return Err(Stop::Cancelled);
    }
    progress.set(0.82);
    let (paint, charts) = match paint {
        Some(p) => (Some(p), None),
        None if unwrap => {
            let u = crate::rebake::unwrap(&pos, &tris, 2048, &Ctl { say: &say, cancel })?;
            (Some(Painting { uv: Arc::new(u.uv), mat: Arc::new(Vec::new()), source: Arc::default() }), Some(u.charts))
        }
        None => (None, None),
    };
    progress.set(0.9);
    let painted = paint.as_ref().is_some_and(|p| !p.source.materials.is_empty());
    let name = h.sent.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    std::fs::create_dir_all(h.sent.parent().unwrap_or(Path::new("."))).map_err(|e| failed(e.into()))?;
    let part = crate::io::painted::Part { name: &name, pos: &pos, tris: &tris, paint: paint.as_ref(), morphs: &targets };
    crate::io::atomic::write(&h.sent, false, |w| crate::io::painted::write(w, &[part], &Progress::default())).map_err(failed)?;
    progress.set(1.0);
    // The time of the file itself, so what comes after it in the folder is compared with when it was really written.
    let at = std::fs::metadata(&h.sent).and_then(|m| m.modified()).unwrap_or_else(|_| SystemTime::now());
    Ok(Written { handoff: h.clone(), tris: tris.len(), from, charts, painted, at })
}

/// The worker for **Bring back**: reads Umber's glTF and lays its UVs and maps over the sculpt's triangles, `pos` being the surface the painting was made for.
fn bring_home(path: &Path, pos: &[Vec3], tris: Arc<Vec<[u32; 3]>>, object: u64, name: String) -> Result<Brought, String> {
    let g = crate::io::glb::read(path, &Progress::default()).map_err(|e| format!("{e:#}"))?;
    let painting = g.painting.ok_or("it has no maps in it (Umber writes them when you export, with Export to Godot)")?;
    if g.pos.is_empty() || painting.uv.len() != g.tris.len() * 3 {
        return Err("it has no UVs".into());
    }
    // The two shapes must be the same model, or the maps would land in the wrong places: a box's extent in each direction is within a few per cent.
    let (a, b) = (crate::mesh::Bounds::of(g.pos.iter().copied()), crate::mesh::Bounds::of(pos.iter().copied()));
    let diag = (b.max - b.min).length().max(1e-9);
    if (a.min - b.min).abs().max((a.max - b.max).abs()).max_element() > diag * 0.1 {
        return Err(format!("it isn't the model that was sent (its box is {:.0} across, the sculpt's {:.0})", (a.max - a.min).length(), diag));
    }
    let laid = crate::transfer::lay_over(&g.pos, &g.tris, &painting.uv, &painting.mat, pos, &tris);
    let mat = if painting.source.materials.len() > 1 { laid.mat } else { Vec::new() };
    let materials = painting.source.materials.len();
    let laid = Painting { uv: Arc::new(laid.uv), mat: Arc::new(mat), source: painting.source.clone() };
    let skin = Skin::build(&laid, tris.clone()).map_err(|e| format!("{e:#}"))?;
    Ok(Brought { skin, tris, object, name, file_tris: g.tris.len(), materials })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::SculptMesh;
    use crate::skin::{MaterialSpec, Source};

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("barro-sendumber-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// What Umber writes, as far as Barro can tell: the sent model with a picture on it, its points split along the seams its UVs make and its triangles in
    /// another order.
    fn painted_by_umber(sent: &Path, out: &Path, flip_order: bool) -> usize {
        let g = crate::io::glb::read(sent, &Progress::default()).unwrap();
        let uv = g.layout.expect("the sent model has UVs").uv;
        let mut order: Vec<usize> = (0..g.tris.len()).collect();
        if flip_order {
            order.reverse();
        }
        let tris: Vec<[u32; 3]> = order.iter().map(|&t| g.tris[t]).collect();
        let uvs: Vec<[f32; 2]> = order.iter().flat_map(|&t| uv[t * 3..t * 3 + 3].iter().copied()).collect();
        let png = |c: [u8; 4]| Arc::new(crate::skin::tests::flat_png(8, 8, c));
        let source = Source { materials: vec![MaterialSpec { base: Some(0), normal: Some(1), rough_metal: Some(2), occlusion: Some(2), ..MaterialSpec::default() }], images: vec![png([180, 40, 30, 255]), png([128, 128, 255, 255]), png([255, 140, 0, 255])] };
        let paint = Painting { uv: Arc::new(uvs), mat: Arc::new(Vec::new()), source: Arc::new(source) };
        crate::io::atomic::write(out, false, |w| crate::io::painted::write(w, &[crate::io::painted::Part { name: "Hero", pos: &g.pos, tris: &tris, paint: Some(&paint), morphs: &[] }], &Progress::default())).unwrap();
        tris.len()
    }

    /// A sphere with two layers (a bump along the normals, a nudge along the headings), the second named and turned up to 150 per cent, its points as they show.
    fn layered() -> SculptMesh {
        use crate::sculptlayers as sl;
        let mut m = SculptMesh::icosphere(3, 1.0);
        sl::add_layer(&mut m).unwrap();
        sl::add_layer(&mut m).unwrap();
        let n = m.pos.len();
        for v in 0..n {
            if v % 3 != 0 {
                m.layers.channel_mut(1).values[v * 3 + 2] = 0.02 * ((v % 7) as f32 - 3.0);
            }
            if v % 5 == 0 {
                m.layers.channel_mut(2).values[v * 3] = 0.03;
            }
        }
        let mut st = sl::stack(&m).unwrap().clone();
        st.list[0].name = "Smile".into();
        st.list[1].name = "Blink".into();
        st.list[1].strength = 1.5;
        sl::set_stack(&mut m, st);
        let effs = sl::stack(&m).unwrap().effs();
        let pos: Vec<Vec3> = (0..n).map(|v| sl::shown(&m, &effs, v)).collect();
        m.set_positions(pos);
        m
    }

    /// The sculpt layers go to Umber as the morph targets the export writes. Umber's loader (`mesh.rs` `gltf_mesh`) reads `POSITION`, normals, UVs and colour and
    /// ignores `targets` and `weights`, and its export (`gltf_keep.rs`) copies the targets through, sparse ones made whole and a vertex an unwrap splits copied
    /// with its offsets: so they are sent, the clay under the layers being the surface that is painted.
    #[test]
    fn the_sculpt_layers_go_to_umber_as_morph_targets_on_the_clay_under_them() {
        use crate::io::morph;
        let m = layered();
        let layers = morph::Source::of_mesh(&m).unwrap();
        let want = layers.morphs();
        let root = temp("morphs");
        let h = Handoff::new(&root, "Hero");
        let (progress, cancel) = (Progress::default(), AtomicBool::new(false));
        // Both with its UVs made here (an unwrap splits points along its seams) and plain.
        for unwrap in [true, false] {
            write_for_umber(&h, &m.pos, &m.tris, None, Some(&layers), None, unwrap, &progress, &cancel, &Context::default()).unwrap();
            let g = gltf::Gltf::from_slice(&std::fs::read(&h.sent).unwrap()).unwrap();
            let blob = g.blob.clone().unwrap();
            let mesh = g.meshes().next().unwrap();
            let prim = mesh.primitives().next().unwrap();
            let r = prim.reader(|_| Some(&blob[..]));
            let points: Vec<Vec3> = r.read_positions().unwrap().map(Vec3::from).collect();
            let moves: Vec<Vec<Vec3>> = r.read_morph_targets().map(|(p, _, _)| p.unwrap().map(Vec3::from).collect()).collect();
            assert_eq!(moves.len(), 2, "unwrap {unwrap}: a target for each layer");
            assert_eq!(morph::names_in(mesh.extras()), ["Smile", "Blink"], "named after the layers");
            assert!(unwrap == (points.len() > m.pos.len()), "an unwrap splits points at its seams, and without one they are the sculpt's");
            // The points are the clay under the layers, not the shape on screen, and each copy of a point has that point's offsets.
            let at: std::collections::HashMap<[u32; 3], usize> = want.base.iter().enumerate().map(|(i, p)| (p.to_array().map(f32::to_bits), i)).collect();
            assert_eq!(at.len(), want.base.len());
            for (k, p) in points.iter().enumerate() {
                let i = at[&p.to_array().map(f32::to_bits)];
                for (t, mv) in want.targets.iter().zip(&moves) {
                    assert_eq!(mv[k], t.delta[i], "unwrap {unwrap}: point {k} is the sculpt's {i}");
                }
            }
            assert!(want.base != m.pos, "the layers show on screen, so the clay differs from the shape");
            // And Barro reads the file back as the same layers.
            let back = crate::io::glb::read(&h.sent, &Progress::default()).unwrap();
            assert_eq!(back.morphs.iter().map(|(t, _)| t.name.as_str()).collect::<Vec<_>>(), ["Smile", "Blink"]);
        }
        // A lighter copy is the model as it shows, with no targets (the thinned export does the same).
        write_for_umber(&h, &m.pos, &m.tris, None, Some(&layers), Some(600), true, &progress, &cancel, &Context::default()).unwrap();
        let g = gltf::Gltf::from_slice(&std::fs::read(&h.sent).unwrap()).unwrap();
        assert_eq!(g.meshes().next().unwrap().primitives().next().unwrap().morph_targets().count(), 0);
        // A sculpt with no layers is as it was.
        write_for_umber(&h, &m.pos, &m.tris, None, None, None, false, &progress, &cancel, &Context::default()).unwrap();
        let g = gltf::Gltf::from_slice(&std::fs::read(&h.sent).unwrap()).unwrap();
        assert_eq!(g.meshes().next().unwrap().primitives().next().unwrap().morph_targets().count(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_sculpt_goes_out_with_uvs_comes_back_painted_and_keeps_its_triangles() {
        let m = SculptMesh::icosphere(4, 1.0);
        let root = temp("trip");
        let h = Handoff::new(&root, "Hero");
        let ctx = Context::default();
        let (progress, cancel) = (Progress::default(), AtomicBool::new(false));
        // A lighter copy, unwrapped here.
        let w = write_for_umber(&h, &m.pos, &m.tris, None, None, Some(900), true, &progress, &cancel, &ctx).unwrap();
        assert_eq!(w.from, m.tris.len());
        assert!(w.tris <= 905 && w.tris > 300 && w.charts.unwrap() >= 4 && !w.painted, "{} triangles, {:?} charts", w.tris, w.charts);
        let sent = crate::io::glb::read(&h.sent, &Progress::default()).unwrap();
        assert_eq!(sent.tris.len(), w.tris);
        assert!(sent.painting.is_none() && sent.layout.as_ref().is_some_and(|l| l.uv.len() == w.tris * 3), "UVs and no maps");
        // Umber paints it (here: stands in) and writes it back, its triangles in another order.
        let out = h.painted.join("Hero.glb");
        std::fs::create_dir_all(&h.painted).unwrap();
        let in_file = painted_by_umber(&h.sent, &out, true);
        assert!(crate::umber::has_maps(&out));
        // It comes home over all of the sculpt's triangles.
        let tris = m.tris.clone();
        let got = bring_home(&out, &m.pos, tris.clone(), 7, "Hero".into()).unwrap();
        assert!(Arc::ptr_eq(&got.tris, &tris) && got.object == 7 && got.file_tris == in_file && got.materials == 1);
        assert_eq!(got.skin.uv.len(), m.tris.len() * 3);
        assert!(Arc::ptr_eq(&got.skin.tris, &tris), "the skin counts for these very triangles");
        assert!(got.skin.uv.iter().all(|c| c[0] >= -0.01 && c[0] <= 1.01 && c[1] >= -0.01 && c[1] <= 1.01), "every corner is on the maps");
        // Neighbouring triangles of the sculpt are in the same chart nearly everywhere: most triangles' corners are close together on the maps.
        let small = (0..m.tris.len()).filter(|&t| {
            let c = &got.skin.uv[t * 3..t * 3 + 3];
            (0..3).all(|k| (c[k][0] - c[(k + 1) % 3][0]).abs() < 0.08 && (c[k][1] - c[(k + 1) % 3][1]).abs() < 0.08)
        });
        assert!(small.count() * 10 > m.tris.len() * 9, "triangles keep their shape on the maps");
        // A file that is some other model is refused, and a model with no maps is too.
        let mut far = m.pos.clone();
        far.iter_mut().for_each(|p| *p *= 3.0);
        assert!(bring_home(&out, &far, tris.clone(), 7, "Hero".into()).err().unwrap().contains("isn't the model"));
        assert!(bring_home(&h.sent, &m.pos, tris, 7, "Hero".into()).err().unwrap().contains("no maps"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_painted_model_sent_as_a_lighter_copy_keeps_its_maps_and_the_same_picture_by_where_it_sits() {
        let m = SculptMesh::icosphere(4, 1.0);
        // UVs as a globe, with a picture that is the colour of the longitude, so what a corner reads can be told from where it is.
        let globe = |p: Vec3| {
            let p = p.normalize();
            [(p.z.atan2(p.x) / std::f32::consts::TAU + 0.5).clamp(0.02, 0.98), (p.y.acos() / std::f32::consts::PI).clamp(0.02, 0.98)]
        };
        // Triangles that cross the seam would be stretched over the whole picture: they are given the first corner's side.
        let uv: Vec<[f32; 2]> = m.tris.iter().flat_map(|t| { let c = t.map(|v| globe(m.pos[v as usize])); let u0 = c[0][0]; c.map(|c| [if (c[0] - u0).abs() > 0.5 { u0 } else { c[0] }, c[1]]) }).collect();
        let source = Source { materials: vec![MaterialSpec { base: Some(0), ..MaterialSpec::default() }], images: vec![Arc::new(crate::skin::tests::flat_png(4, 4, [10, 200, 90, 255]))] };
        let paint = Painting { uv: Arc::new(uv), mat: Arc::new(Vec::new()), source: Arc::new(source) };
        let root = temp("painted");
        let h = Handoff::new(&root, "Painted");
        let (progress, cancel) = (Progress::default(), AtomicBool::new(false));
        let w = write_for_umber(&h, &m.pos, &m.tris, Some(&paint), None, Some(800), false, &progress, &cancel, &Context::default()).unwrap();
        assert!(w.painted && w.charts.is_none() && w.tris < 900);
        let sent = crate::io::glb::read(&h.sent, &Progress::default()).unwrap();
        let p = sent.painting.expect("the maps went with it");
        assert_eq!(p.source.images.len(), 1);
        assert_eq!(p.uv.len(), sent.tris.len() * 3);
        // Where the lighter copy's corners are, the globe says what their UVs should be (away from the seam and the poles): they read the sculpt's maps by place.
        let mut checked = 0;
        for (t, tri) in sent.tris.iter().enumerate() {
            for c in 0..3 {
                let p3 = sent.pos[tri[c] as usize];
                let want = globe(p3);
                if want[0] < 0.2 || want[0] > 0.8 || want[1] < 0.2 || want[1] > 0.8 {
                    continue;
                }
                let got = p.uv[t * 3 + c];
                assert!((got[0] - want[0]).abs() < 0.1 && (got[1] - want[1]).abs() < 0.1, "{got:?} vs {want:?}");
                checked += 1;
            }
        }
        assert!(checked > 100);
        let _ = std::fs::remove_dir_all(root);
    }
}
