//! Reference pictures in the window: the pinboard panel (`refpanel.rs`), reading pictures on workers (dropped on the window, picked from a
//! dialog, pasted from the clipboard, or named in `BARRO_REFS` for the captures and the bench), and the drag that slides a laid picture in
//! the view. The pictures themselves, their saving and what the card draws are in `refpics.rs`, `io/barro.rs` and `refquad.rs`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use egui::{Context, Rect};
use glam::Vec3;

use super::BarroApp;
use crate::refpanel::{self, Action};
use crate::refpics::{self, Book, Face, Image, Placement};

/// A picture read on a worker, on its way to the pinboard.
struct Added {
    name: String,
    path: Option<String>,
    bytes: Option<Arc<Vec<u8>>>,
    image: Result<Arc<Image>, String>,
    /// The plane to lay it on once it is in (the captures and the bench ask for one).
    face: Option<Face>,
    /// A picture read again, which keeps its number and its place.
    again: Option<u32>,
}

#[derive(Default)]
pub struct Refs {
    pub book: Book,
    pub panel: refpanel::Panel,
    reading: Vec<Receiver<Added>>,
    picking: Option<Receiver<Vec<PathBuf>>>,
    /// The picture the drag in the view slides, while that is switched on.
    pub moving: Option<u32>,
    dragging: bool,
    pasted: usize,
    /// What was drawn last (see `refpics::QuadDraw::key`), so the view is drawn again when a picture changes or fades.
    pub drawn: Vec<(u32, usize, [f32; 10], bool)>,
    /// `BARRO_REFS`, not yet asked for.
    start: Vec<(Face, PathBuf, f32)>,
    /// `BARRO_REFS_SNAP=front|side|top` turns the camera to look along that plane's axis when the pictures are asked for.
    snap: Option<Face>,
    /// Frames run, so `BARRO_REFS` waits for the shape `BARRO_SHAPE` opens with (a new scene clears the pictures).
    age: u32,
}

impl Refs {
    /// `BARRO_REFS=front:/a.png,side:/b.jpg:0.4,top:/c.png` opens with those pictures laid (the optional last number is the opacity),
    /// so the bench and the captures cover them. `BARRO_REFS_FOLD=1` leaves the pinboard folded.
    pub fn from_env() -> Refs {
        let mut r = Refs::default();
        r.snap = std::env::var("BARRO_REFS_SNAP").ok().and_then(|v| match v.as_str() {
            "front" => Some(Face::Front),
            "side" => Some(Face::Side),
            "top" => Some(Face::Top),
            _ => None,
        });
        if let Ok(list) = std::env::var("BARRO_REFS") {
            for item in list.split(',').filter(|s| !s.is_empty()) {
                let mut parts = item.splitn(2, ':');
                let (face, rest) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
                let face = match face {
                    "front" => Face::Front,
                    "side" => Face::Side,
                    _ => Face::Top,
                };
                // A trailing ":0.4" is an opacity, unless the rest is a path that happens to end so.
                let (path, opacity) = match rest.rsplit_once(':').and_then(|(p, o)| o.parse::<f32>().ok().map(|o| (p, o))) {
                    Some((p, o)) => (p.to_string(), o),
                    None => (rest.to_string(), 0.55),
                };
                r.start.push((face, PathBuf::from(path), opacity));
            }
        }
        r
    }
}

/// Reads a file's bytes and decodes them, for a worker.
fn read_path(path: &std::path::Path, face: Option<Face>, again: Option<u32>) -> Added {
    let name = path.file_name().map_or_else(|| "Picture".to_string(), |n| n.to_string_lossy().into_owned());
    let bytes = match std::fs::metadata(path) {
        Ok(m) if m.len() as usize > refpics::MAX_FILE => Err(format!("that file is bigger than {} MB, which is more than a reference picture needs", refpics::MAX_FILE >> 20)),
        Ok(_) => std::fs::read(path).map_err(|e| format!("{e}")),
        Err(e) => Err(format!("{e}")),
    };
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()).to_string_lossy().into_owned();
    match bytes {
        Ok(b) => {
            let image = refpics::decode(&b).map(Arc::new).map_err(|e| format!("{e:#}"));
            Added { name, path: Some(abs), bytes: Some(Arc::new(b)), image, face, again }
        }
        Err(e) => Added { name, path: Some(abs), bytes: None, image: Err(e), face, again },
    }
}

impl BarroApp {
    /// A new project or a model opened has none of the last one's pictures.
    pub(super) fn refs_clear(&mut self) {
        self.refs.book = Book::default();
        self.refs.moving = None;
        self.refs.dragging = false;
        self.refs.panel.selected = None;
        self.refs.reading.clear();
    }

    fn refs_spawn(&mut self, ctx: &Context, work: impl FnOnce() -> Added + Send + 'static) {
        let (tx, rx) = channel();
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(work());
            ctx2.request_repaint();
        });
        self.refs.reading.push(rx);
    }

    /// Reads these picture files on workers, and puts each on the pinboard when it is read.
    pub(super) fn refs_add_files(&mut self, ctx: &Context, paths: Vec<PathBuf>) {
        let room = refpics::MAX_PICTURES.saturating_sub(self.refs.book.list.len() + self.refs.reading.len());
        let mut skipped = 0;
        let mut took = 0;
        for p in paths {
            if !refpics::is_picture_name(&p) {
                skipped += 1;
                continue;
            }
            if took >= room {
                self.files.say(format!("The pinboard holds up to {} pictures", refpics::MAX_PICTURES));
                break;
            }
            took += 1;
            self.refs_spawn(ctx, move || read_path(&p, None, None));
        }
        if skipped > 0 && took == 0 {
            self.files.say("Only PNG and JPEG pictures go on the pinboard");
        }
    }

    fn refs_add_bytes(&mut self, ctx: &Context, name: String, bytes: Vec<u8>) {
        if self.refs.book.list.len() + self.refs.reading.len() >= refpics::MAX_PICTURES {
            self.files.say(format!("The pinboard holds up to {} pictures", refpics::MAX_PICTURES));
            return;
        }
        self.refs_spawn(ctx, move || {
            let image = refpics::decode(&bytes).map(Arc::new).map_err(|e| format!("{e:#}"));
            Added { name, path: None, bytes: Some(Arc::new(bytes)), image, face: None, again: None }
        });
    }

    /// Takes in what came to the window this frame: files dropped on it, and a picture (or the path of one) pasted.
    fn refs_input(&mut self, ctx: &Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if !dropped.is_empty() {
            let paths: Vec<PathBuf> = dropped.iter().map(|f| f.path().to_path_buf()).collect();
            if !paths.is_empty() {
                self.refs_add_files(ctx, paths);
            }
        }
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let pasted: Vec<egui::Event> = ctx.input(|i| i.events.iter().filter(|e| matches!(e, egui::Event::PasteImage(_) | egui::Event::Paste(_))).cloned().collect());
        for e in pasted {
            match e {
                egui::Event::PasteImage(img) => {
                    let [w, h] = img.size;
                    let rgba: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_srgba_unmultiplied()).collect();
                    match crate::io::png::encode(w as u32, h as u32, &rgba) {
                        Ok(png) => {
                            self.refs.pasted += 1;
                            let name = refpics::pasted_name(self.refs.pasted);
                            self.refs_add_bytes(ctx, name, png);
                        }
                        Err(e) => self.files.say(format!("Couldn't take that picture: {e:#}")),
                    }
                }
                egui::Event::Paste(text) => {
                    // A file manager copies the file's path (or a file:// address) as text.
                    let paths: Vec<PathBuf> = text.lines().map(|l| PathBuf::from(l.trim().strip_prefix("file://").unwrap_or(l.trim()))).filter(|p| refpics::is_picture_name(p) && p.is_file()).collect();
                    if !paths.is_empty() {
                        self.refs_add_files(ctx, paths);
                    }
                }
                _ => {}
            }
        }
    }

    /// Once a frame, before the panels: asks for what `BARRO_REFS` named, takes in what has been read, and what came to the window.
    pub(super) fn refs_frame(&mut self, ctx: &Context) {
        self.refs.age = self.refs.age.saturating_add(1);
        if !self.refs.start.is_empty() {
            ctx.request_repaint();
        }
        if !self.refs.start.is_empty() && self.refs.age > 40 {
            if let Some(f) = self.refs.snap.take() {
                self.cam.rot = f.snap().rotation();
            }
            for (face, path, opacity) in std::mem::take(&mut self.refs.start) {
                self.refs_spawn(ctx, move || {
                    let mut a = read_path(&path, Some(face), None);
                    a.name = format!("{}|{opacity}", a.name);
                    a
                });
            }
        }
        self.refs_input(ctx);
        if let Some(rx) = &self.refs.picking
            && let Ok(paths) = rx.try_recv()
        {
            self.refs.picking = None;
            self.refs_add_files(ctx, paths);
        }
        let mut arrived = Vec::new();
        self.refs.reading.retain(|rx| match rx.try_recv() {
            Ok(a) => {
                arrived.push(a);
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(_) => false,
        });
        for mut a in arrived {
            // The bench names an opacity after the file name.
            let mut opacity = None;
            if let Some((n, o)) = a.name.rsplit_once('|') {
                opacity = o.parse::<f32>().ok();
                a.name = n.to_string();
            }
            self.refs_arrived(a, opacity);
        }
        // Esc puts a move away, unless the large view is open (it takes the key first).
        if self.refs.moving.is_some() && !self.refs.panel.large_open() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.refs.moving = None;
        }
    }

    fn refs_arrived(&mut self, a: Added, opacity: Option<f32>) {
        let (image, problem) = match a.image {
            Ok(i) => (Some(i), None),
            Err(e) => (None, Some(e)),
        };
        if let Some(id) = a.again {
            if let Some(p) = self.refs.book.get_mut(id) {
                p.image = image;
                p.problem = problem;
                if a.bytes.is_some() {
                    p.bytes = a.bytes;
                }
            }
            self.files.changed();
            return;
        }
        if let Some(why) = &problem {
            self.files.say(format!("Couldn't take {}: {why}", a.name));
            // A file that can't be read isn't kept (only a project's own pictures are, so they can be found again).
            return;
        }
        if self.refs.book.full() {
            self.files.say(format!("The pinboard holds up to {} pictures", refpics::MAX_PICTURES));
            return;
        }
        if let Some(i) = &image {
            log::info!("reference picture {}: {} x {} kept, {} mips", a.name, i.w, i.h, i.mips.len());
        }
        let id = self.refs.book.add(a.name, a.path, a.bytes, image, None);
        self.refs.panel.folded = false;
        self.refs.panel.selected = Some(id);
        if let Some(face) = a.face {
            self.refs_lay(id, Some(face));
            if let (Some(o), Some(p)) = (opacity, self.refs.book.get_mut(id).and_then(|p| p.place.as_mut())) {
                p.opacity = o;
            }
        }
        self.files.changed();
    }

    /// Lays a picture on a plane, centred on the model and as tall as it, or takes it off. A picture already laid keeps its size and look.
    fn refs_lay(&mut self, id: u32, to: Option<Face>) {
        let b = self.scene_bounds();
        let Some(p) = self.refs.book.get_mut(id) else { return };
        match (to, p.place.as_mut()) {
            (None, _) => {
                p.place = None;
                if self.refs.moving == Some(id) {
                    self.refs.moving = None;
                }
            }
            (Some(f), Some(old)) => {
                let middle = old.middle();
                old.face = f;
                let (r, u, o) = f.axes();
                old.offset = [middle.dot(r), middle.dot(u), middle.dot(o)];
            }
            (Some(f), None) => {
                let aspect = p.aspect();
                p.place = Some(Placement::fitted(f, b.min, b.max, aspect));
            }
        }
    }

    /// The pinboard, bottom right above the Layers panel, and what it asks for.
    pub(super) fn refs_panel(&mut self, ctx: &Context, vp: Rect) {
        let lift = 30.0 + self.objpanel.height + 10.0 + self.layers.panel.height + 10.0;
        let state = refpanel::State { why_not_add: self.refs.book.full().then_some("The pinboard holds up to 12 pictures"), moving: self.refs.moving, reading: self.refs.reading.len() };
        let reach = self.scene_bounds().radius().max(1e-3);
        let mut actions = self.refs.panel.show(ctx, vp, lift, &mut self.refs.book, reach, &state);
        // Asked for from the Objects panel's Add menu.
        if std::mem::take(&mut self.refs_add) && state.why_not_add.is_none() {
            actions.push(Action::Add);
        }
        for a in actions {
            match a {
                Action::Add => {
                    if self.refs.picking.is_none() {
                        let (tx, rx) = channel();
                        let ctx2 = ctx.clone();
                        std::thread::spawn(move || {
                            let picked = crate::dialog::file().set_title("Add reference pictures").add_filter("PNG and JPEG pictures", &["png", "jpg", "jpeg"]).pick_files().unwrap_or_default();
                            let _ = tx.send(picked);
                            ctx2.request_repaint();
                        });
                        self.refs.picking = Some(rx);
                    }
                }
                Action::Paste => ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste),
                Action::Remove(id) => {
                    self.refs.book.remove(id);
                    if self.refs.moving == Some(id) {
                        self.refs.moving = None;
                    }
                    self.files.changed();
                }
                Action::Inside(on) => {
                    self.refs.book.inside = on;
                    self.files.changed();
                }
                Action::Moving(m) => self.refs.moving = m,
                Action::Lay(id, to) => {
                    self.refs_lay(id, to);
                    self.files.changed();
                }
                Action::Edited => self.files.changed(),
                Action::Reread(id) => {
                    if let Some(path) = self.refs.book.get(id).and_then(|p| p.path.clone()) {
                        self.refs_spawn(ctx, move || read_path(std::path::Path::new(&path), None, Some(id)));
                    }
                }
            }
        }
        self.objpanel.over |= self.refs.panel.over;
    }

    /// A press in the view while a picture is being moved starts the drag.
    pub(super) fn refs_press(&mut self, space: bool) -> bool {
        let moving = self.refs.moving.and_then(|id| self.refs.book.get(id)).is_some_and(|p| p.place.as_ref().is_some_and(|pl| !pl.locked));
        if moving && !space {
            self.refs.dragging = true;
        }
        self.refs.dragging
    }

    /// While the drag goes on: the pointer's move slides the picture on its plane (Ctrl resizes it about its middle).
    pub(super) fn refs_drag(&mut self, ctx: &Context, rect: Rect) {
        if !self.refs.dragging {
            return;
        }
        let (down, delta, ctrl) = ctx.input(|i| (i.pointer.primary_down(), i.pointer.delta(), i.modifiers.ctrl));
        if !down {
            self.refs.dragging = false;
            return;
        }
        let Some(id) = self.refs.moving else { return };
        let cam = self.cam.clone();
        let Some(pl) = self.refs.book.get_mut(id).and_then(|p| p.place.as_mut()) else { return };
        if ctrl {
            pl.scale((-delta.y * 0.005).exp());
        } else {
            let per_point = cam.world_per_point(cam.depth_of(pl.middle()), rect.height());
            let world = cam.rot * Vec3::X * (delta.x * per_point) + cam.rot * Vec3::Y * (-delta.y * per_point);
            let (right, up, _) = pl.face.axes();
            pl.nudge(world.dot(right), world.dot(up));
        }
        self.files.changed();
    }

    /// A line over the view while pictures are being dragged over it, so the window says it will take them.
    pub(super) fn refs_drop_hint(&self, ui: &mut egui::Ui, rect: Rect) {
        let n = ui.ctx().input(|i| i.raw.hovered_files.len());
        if n == 0 {
            return;
        }
        let p = ui.painter();
        p.rect_stroke(rect.shrink(6.0), 12.0, egui::Stroke::new(2.0, crate::theme::pal().accent), egui::StrokeKind::Inside);
        let text = if n == 1 { "Drop the picture to put it on the pinboard".to_string() } else { format!("Drop the {n} pictures to put them on the pinboard") };
        let galley = p.layout_no_wrap(text, crate::theme::medium(14.0), crate::theme::pal().on_accent);
        let size = galley.size() + egui::Vec2::new(32.0, 18.0);
        let at = Rect::from_center_size(rect.center_bottom() - egui::Vec2::new(0.0, 90.0), size);
        p.rect_filled(at, 12.0, crate::theme::pal().accent);
        p.galley(at.center() - galley.size() / 2.0, galley, crate::theme::pal().on_accent);
    }

}

impl Refs {
    /// The pictures the card draws for this camera, and every picture that is laid (shown or not).
    pub(super) fn quads(&self, cam: &crate::camera::OrbitCamera) -> (Vec<refpics::QuadDraw>, Vec<u32>) {
        let placed = self.book.list.iter().filter(|p| p.place.is_some() && p.image.is_some()).map(|p| p.id).collect();
        (refpics::draws(&self.book, cam), placed)
    }
}
