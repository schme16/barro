//! Making one object from others: a **mirror** copy across a plane, a **merge** of the picked objects into one mesh, and arranging the panel
//! (folders, order). Each is one undo step, a mark on the history of the object in hand that the scene follows (`splitlink.rs`): undoing a
//! mirror takes the copy away, undoing a merge gives the objects back, undoing a folder or a move puts the panel as it was.
//!
//! The meshes are built on a worker (`combine.rs`), as a copy or a boolean is, so a big model doesn't hold the window.

use std::sync::mpsc::{Receiver, TryRecvError, channel};

use egui::Context;
use glam::{Affine3A, Vec3};

use super::BarroApp;
use super::levels::pool;
use crate::combine::{self, Piece};
use crate::history::MeshData;
use crate::io::snapshot::PageCache;
use crate::mesh::SculptMesh;
use crate::objects::Objects;

/// What a finished job brings back.
struct Done {
    mesh: SculptMesh,
    pos_cache: PageCache<Vec3>,
    /// A merge also brings the object it replaced, as undo keeps it, and the new one.
    steps: Option<(MeshData, MeshData)>,
    /// Whether what went in had subdivision levels and the result doesn't (they were not alike enough to go on together).
    dropped_levels: bool,
}

enum What {
    /// A mirror of the object with this number, to stand here, called this.
    Mirror { source: u64, name: String, placement: Affine3A },
    /// The picked objects (by number) joined into the one in hand.
    Merge { sources: Vec<u64> },
}

struct Job {
    what: What,
    rx: Receiver<Result<Done, String>>,
}

#[derive(Default)]
pub struct Compose {
    job: Option<Job>,
}

impl Compose {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }
}

impl BarroApp {
    /// Why a mirror or a merge can't start now, if it can't.
    pub(super) fn compose_blocked(&self) -> Option<&'static str> {
        if self.compose.busy() {
            Some("Wait for the last one to finish")
        } else if self.active.is_some() || self.nav.is_some() {
            Some("Finish the stroke first")
        } else if self.history.busy() || self.mask_tools.busy() || self.swapping() || self.remesh_holding() {
            Some("Wait for this object to finish rebuilding")
        } else {
            None
        }
    }

    /// Why the picked objects can't be merged, if they can't.
    pub(super) fn merge_blocked(&self) -> Option<&'static str> {
        let ids = self.objs.targets();
        if ids.len() < 2 {
            return Some("Pick two or more objects first: Ctrl click adds one, Shift click picks a run");
        }
        if ids.iter().any(|id| self.objs.index_of(*id).is_some_and(|i| self.objs.is_locked(i))) {
            return Some("A locked object can't be merged: unlock it first");
        }
        self.compose_blocked()
    }

    /// The keys for Merge and Mirror: Ctrl+Shift+M merges the picked objects, Ctrl+Shift+X, Y or Z mirrors the object in hand across the scene's
    /// plane, and with Alt too across its own. Each says why when it can't, as the buttons do.
    pub(super) fn compose_keys(&mut self, ctx: &Context) {
        use egui::{Key, Modifiers as M};
        let (merge, mirror) = ctx.input_mut(|i| {
            let mirror = [Key::X, Key::Y, Key::Z].iter().enumerate().find_map(|(axis, k)| {
                if i.consume_key(M::COMMAND | M::SHIFT | M::ALT, *k) {
                    Some((axis, false))
                } else {
                    i.consume_key(M::COMMAND | M::SHIFT, *k).then_some((axis, true))
                }
            });
            (i.consume_key(M::COMMAND | M::SHIFT, Key::M), mirror)
        });
        if merge {
            self.merge_picked(ctx);
        }
        if let Some((axis, world)) = mirror {
            let i = self.objs.active;
            self.mirror_object(ctx, i, axis, world);
        }
    }

    /// Starts a mirror copy of object `i`: across the scene's X, Y or Z plane (`world`), or the object's own.
    pub(super) fn mirror_object(&mut self, ctx: &Context, i: usize, axis: usize, world: bool) {
        if let Some(why) = self.compose_blocked() {
            self.files.say(why);
            return;
        }
        if i >= self.objs.len() {
            return;
        }
        let source = self.objs.list[i].id;
        let name = format!("{} mirrored", self.objs.list[i].name);
        let placement = combine::mirrored_placement(self.transform_of(i), axis, world);
        let snap = self.snapshot_of(|_, k| k == i);
        let ctx2 = ctx.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pool().install(|| {
                    let data = scene_data(snap.into_scene());
                    let had_levels = data.multi.is_some();
                    let mesh = combine::mirror(&data, axis).into_mesh();
                    let pos_cache = PageCache::build(&mesh.pos);
                    let dropped_levels = had_levels && mesh.multi.is_none();
                    Ok(Done { mesh, pos_cache, steps: None, dropped_levels })
                })
            }));
            let _ = tx.send(done.unwrap_or_else(|_| Err("something went wrong inside Barro while mirroring it".to_string())));
            ctx2.request_repaint();
        });
        self.compose.job = Some(Job { what: What::Mirror { source, name, placement }, rx });
    }

    /// Starts joining the picked objects into one mesh, in the one in hand (or the first of them, which is made the one in hand).
    pub(super) fn merge_picked(&mut self, ctx: &Context) {
        if let Some(why) = self.merge_blocked() {
            self.files.say(why);
            return;
        }
        let ids = self.objs.targets();
        let in_hand = self.objs.current().id;
        if !ids.contains(&in_hand) {
            let Some(first) = self.objs.index_of(ids[0]) else { return };
            if !self.activate(first) {
                return;
            }
        }
        let target = self.objs.current().id;
        let sources: Vec<u64> = ids.iter().copied().filter(|id| *id != target).collect();
        let place = self.object;
        let multi = self.mesh.multi.clone();
        let wanted = ids.clone();
        let snap = self.snapshot_of(|objs, k| wanted.contains(&objs.list[k].id));
        let at = self.objs.list.iter().take(self.objs.active).filter(|o| ids.contains(&o.id)).count();
        let ctx2 = ctx.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pool().install(|| {
                    let mut first = snap.into_scene();
                    let rest = std::mem::take(&mut first.more);
                    let scenes: Vec<crate::io::Scene> = std::iter::once(first).chain(rest).collect();
                    let had_levels = scenes.iter().any(|s| s.multires.is_some());
                    let into_target = place.inverse();
                    let mut pieces: Vec<Piece> = scenes
                        .into_iter()
                        .map(|s| {
                            let there = Affine3A::from_cols_array(&s.props.transform);
                            Piece { data: scene_data(s), into: into_target * there }
                        })
                        .collect();
                    // The one in hand goes first in the result, wherever it stood in the list.
                    pieces.swap(0, at);
                    let before = MeshData { multi, ..pieces[0].data.clone_data() };
                    let mesh = combine::merge(pieces).into_mesh();
                    let after = MeshData::of(&mesh);
                    let pos_cache = PageCache::build(&mesh.pos);
                    let dropped_levels = had_levels && mesh.multi.is_none();
                    Ok(Done { mesh, pos_cache, steps: Some((before, after)), dropped_levels })
                })
            }));
            let _ = tx.send(done.unwrap_or_else(|_| Err("something went wrong inside Barro while merging them".to_string())));
            ctx2.request_repaint();
        });
        self.compose.job = Some(Job { what: What::Merge { sources }, rx });
    }

    /// Once a frame: takes a finished job and puts its object in the scene.
    pub(super) fn compose_frame(&mut self, ctx: &Context) {
        let Some(job) = &self.compose.job else { return };
        match job.rx.try_recv() {
            Err(TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(50)),
            Err(TryRecvError::Disconnected) => self.compose.job = None,
            Ok(result) => {
                let Job { what, .. } = self.compose.job.take().unwrap();
                match result {
                    Err(why) => self.files.problem = Some(format!("{why}.\n\nThe scene is as it was.")),
                    Ok(done) => match what {
                        What::Mirror { source, name, placement } => self.mirror_land(done, source, name, placement),
                        What::Merge { sources } => self.merge_land(done, sources),
                    },
                }
            }
        }
    }

    fn mirror_land(&mut self, done: Done, source: u64, name: String, placement: Affine3A) {
        let Some(from) = self.objs.index_of(source) else { return };
        let done_dropped = done.dropped_levels;
        let (folder, visible, ghost) = {
            let o = &self.objs.list[from];
            (o.folder, o.visible, o.ghost)
        };
        let slot = self.new_slot(done.mesh, done.pos_cache);
        let at = self.objs.add_at(from + 1, &name, slot);
        let o = &mut self.objs.list[at];
        (o.transform, o.folder, o.visible, o.ghost) = (placement, folder, visible, ghost);
        let (id, said) = (o.id, o.name.clone());
        let dropped = done_dropped;
        self.objs.normalise();
        // The copy is part of one undo step on the object in hand: undoing it takes the copy away, redoing it brings it back.
        let parent = self.objs.current().id;
        let mark = format!("Mirror {}", self.objs.list.iter().find(|o| o.id == source).map_or("", |o| o.name.as_str()));
        self.history.push_marker(&mark);
        if let Some(step) = self.history.newest() {
            self.splits.add(parent, step, id);
        }
        self.files.changed();
        let more = if dropped { " (its subdivision levels carry sculpt layers, so the copy has none)" } else { "" };
        self.files.say(format!("Made {said}{more}"));
    }

    fn merge_land(&mut self, done: Done, sources: Vec<u64>) {
        let Some((before, after)) = done.steps else { return };
        let target = self.objs.current().id;
        let names: Vec<String> = sources.iter().filter_map(|id| self.objs.index_of(*id)).map(|i| self.objs.list[i].name.clone()).collect();
        self.adopt_mesh(done.mesh, done.pos_cache, before, after);
        self.history.label(format!("Merge {} objects", names.len() + 1));
        let step = self.history.newest();
        // The objects that went in leave the list with the step: undoing it brings each back, with its own history.
        let mut gone: Vec<(usize, u64)> = sources.iter().filter_map(|id| self.objs.index_of(*id).map(|i| (i, *id))).collect();
        gone.sort();
        let mut taken = Vec::new();
        for &(at, id) in gone.iter().rev() {
            let object = self.objs.list.remove(at);
            taken.push((at, id, object));
            if let Some(r) = &mut self.renderer {
                r.forget(id);
            }
        }
        taken.reverse();
        if let Some(step) = step {
            for (at, _, object) in taken {
                self.splits.add_consumed(target, step, at, object);
            }
        }
        self.objs.active = self.objs.index_of(target).unwrap_or(0);
        self.objs.selected.clear();
        self.objs.normalise();
        self.drawn = None;
        self.files.changed();
        let more = if done.dropped_levels { " (the subdivision levels are dropped; undo brings them back)" } else { "" };
        self.files.say(format!("Merged {} into {}{more}", names.join(", "), self.objs.current().name));
    }

    /// Changes how the panel is arranged as one undo step, if it changes at all. `change` says whether it did anything.
    pub(super) fn arrange(&mut self, name: &str, change: impl FnOnce(&mut Objects) -> bool) {
        let before = self.objs.layout();
        if !change(&mut self.objs) {
            return;
        }
        let after = self.objs.layout();
        if before == after {
            return;
        }
        let parent = self.objs.current().id;
        self.history.push_marker(name);
        if let Some(step) = self.history.newest() {
            self.splits.add_arrangement(parent, step, before, after);
        }
        self.drawn = None;
        self.files.changed();
    }

    /// The picked objects (or the one in hand) into a new folder.
    pub(super) fn group_picked(&mut self) {
        let ids = self.objs.targets();
        let mut made = None;
        self.arrange("Group into a folder", |objs| {
            made = objs.group(&ids, "Folder");
            made.is_some()
        });
        self.objs.selected.clear();
        // Its name is asked for straight away, since "Folder" says nothing.
        self.objs.renaming_folder = made;
    }
}

/// An object's mesh as a worker has it from a snapshot: points, triangles, mask, hidden triangles and face sets.
fn scene_data(scene: crate::io::Scene) -> MeshData {
    let mask: Vec<f32> = scene.layers.iter().find(|l| l.name == crate::mask::LAYER).map(|l| l.values.clone()).unwrap_or_default();
    // An object that goes into a merge keeps its sculpt layers in its own side of the step, so undo has them.
    let layers = crate::sculptlayers::layers_from_files(&scene.layers, scene.pos.len()).map(std::sync::Arc::new);
    MeshData { pos: scene.pos, tris: scene.tris, mask, hidden: scene.hidden, sets: scene.sets, multi: scene.multires, layers }
}
