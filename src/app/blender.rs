//! The window's side of the Blender bridge (`bridge.rs`): models Blender sends are opened, and **File > Send back to Blender** writes the sculpt where
//! Blender's add-on is waiting for it (`io/reply.rs` says what is in the file).
//!
//! A model that came from Blender remembers which of Blender's points each of its own is (`Round::numbers`), and the triangles it started with.
//! A stroke only moves points, so while the triangles are still those, the reply says so and Blender can lay it over its own mesh as a shape key.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::Context;

use super::BarroApp;
use super::files::After;
use crate::bridge::{Args, Bridge, Request};

/// A model that came from Blender, open now.
pub struct Round {
    /// Blender's number for each point of the model, in the model's own order; none when the file had no numbers.
    numbers: Option<Vec<u32>>,
    /// The triangles as they were opened: if they're the same at the end, no point has been added, joined or moved to another place in the list.
    tris: Arc<Vec<[u32; 3]>>,
    /// Where **Send back to Blender** writes.
    reply: Option<PathBuf>,
    /// What Blender sent as to UVs and materials, when it sent any: given back over the new triangles if a remesh, a decimate or a cut changes them (`io/reply.rs`).
    sent: Option<Arc<crate::io::reply::Sent>>,
}

#[derive(Default)]
pub struct Blender {
    bridge: Option<Bridge>,
    /// Sends heard and not yet opened (one is opened at a time, and not while a file is being read or asked about).
    queue: Vec<Request>,
    /// Models asked to open, and where each one's reply goes, until the open job comes back.
    expecting: Vec<(PathBuf, Option<PathBuf>)>,
    round: Option<Round>,
    /// The bench has opened its model and is waiting for strokes to finish before it writes the reply.
    bench: bool,
}

impl Blender {
    /// Where the model open now sends its reply, if it came from Blender and the add-on said where.
    pub fn reply(&self) -> Option<&Path> {
        self.round.as_ref().and_then(|r| r.reply.as_deref())
    }
}

/// Blender's number for each point of a mesh built from a file, given the number of each point as the file listed them and that list's own points
/// (the mesh sorts its points into pages, which `paged_order` says how).
pub(super) fn numbers_in_mesh_order(pos: &[glam::Vec3], numbers: &[u32]) -> Vec<u32> {
    crate::mesh::paged_order(pos).iter().map(|&old| numbers[old as usize]).collect()
}

impl BarroApp {
    /// Called once the window exists: starts listening, and opens the model the command line named.
    pub fn blender_start(&mut self, ctx: &Context) {
        if !self.files.on_for_blender() {
            return;
        }
        // The bench is a run of its own and shouldn't take another Barro's sends (or leave a pid file behind for them).
        if self.bench.is_none() && self.recipe_play.is_none() {
            self.blender.bridge = Bridge::start(ctx);
        }
        let args = Args::from_env();
        if let Some(file) = args.from {
            self.blender.queue.push(Request { file, reply: args.reply });
        }
    }

    /// Called every frame: opens what Blender sent.
    pub fn blender_frame(&mut self, ctx: &Context) {
        if let Some(b) = &mut self.blender.bridge {
            let heard = b.poll();
            if !heard.is_empty() {
                self.blender.queue.extend(heard);
            }
        }
        if self.blender.queue.is_empty() || !self.files.ready_for_blender() {
            return;
        }
        let Request { file, reply } = self.blender.queue.remove(0);
        self.blender.expecting.retain(|(f, _)| *f != file);
        self.blender.expecting.push((file.clone(), reply));
        // The model is on its way in; unsaved work is asked about first, as for any other open.
        self.replace_with(ctx, After::OpenPath(file));
        ctx.request_repaint();
    }

    /// A file has been opened: if Blender sent it, this is the model to send back.
    pub(super) fn blender_opened(&mut self, path: &Path, numbers: Option<Vec<u32>>, (layout, names): (Option<crate::skin::Painting>, Vec<String>)) {
        let at = self.blender.expecting.iter().position(|(f, _)| f == path);
        // A model that came with pictures keeps its UVs in its painting; one that didn't, in the layout the file gave.
        let painting = self.mesh.skin().map(|s| s.painting()).or(layout);
        self.blender.round = at.map(|at| {
            let (_, reply) = self.blender.expecting.remove(at);
            let sent = painting.map(|painting| Arc::new(crate::io::reply::Sent { pos: Arc::new(self.mesh.pos.clone()), tris: self.mesh.tris.clone(), painting, names }));
            Round { numbers, tris: self.mesh.tris.clone(), reply, sent }
        });
    }

    /// **File > Send back to Blender**: writes the sculpt for the add-on to bring back.
    pub(super) fn send_back(&mut self, ctx: &Context) {
        let Some(round) = &self.blender.round else { return };
        let Some(path) = round.reply.clone() else { return };
        let (numbers, sent, layout) = (round.numbers.clone(), round.tris.clone(), round.sent.clone());
        self.start_send_back(ctx, path, numbers, sent, layout);
    }

    /// The bench's end: writes the reply at once, on this thread, and says what it holds. Only with `--reply`, and only once.
    pub(super) fn blender_bench_finish(&mut self) {
        let Some(round) = self.blender.round.take() else { return };
        let Some(path) = round.reply.clone() else { return };
        let snap = self.snapshot_of(|o, i| o.exported(i));
        let (scene, numbers) = crate::io::reply::prepare(snap.into_scene(), round.numbers.as_deref(), &round.tris);
        let kept = numbers.is_some();
        let layout = crate::io::reply::layout_for(&scene, numbers.as_deref(), round.sent.as_deref());
        match crate::io::atomic::write(&path, false, |w| crate::io::reply::write(w, &scene, numbers.as_deref(), layout.as_ref(), &crate::io::Progress::default())) {
            Ok(()) => println!("blender: reply written to {}, {} points, {} triangles, order {}, {}", path.display(), scene.pos.len(), scene.tris.len(), if kept { "kept" } else { "not kept" }, if layout.is_some() { "with UVs" } else { "no UVs" }),
            Err(e) => {
                println!("blender: couldn't write the reply: {e:#}");
                std::process::exit(1);
            }
        }
    }

    /// The bench waits for the model from Blender to be in before it starts its strokes. True while it isn't.
    pub(super) fn blender_bench_step(&mut self, ctx: &Context) -> bool {
        if Args::from_env().from.is_none() {
            return false;
        }
        let waiting = !self.blender.bench && (!self.blender.queue.is_empty() || self.files.working() || self.blender.round.is_none());
        if waiting {
            ctx.request_repaint();
            return true;
        }
        self.blender.bench = true;
        false
    }
}
