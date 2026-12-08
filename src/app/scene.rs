//! The window's side of the scene (`objects.rs`): making another object the one in hand, adding, copying and
//! deleting objects, what is drawn and what a click can reach, and the Objects panel's actions.
//!
//! The window's own fields (`mesh`, `history`, `level` and the save caches) always belong to the active object.
//! Making another one active swaps them with its parked slot, and the card swaps buffers the same way
//! (`Renderer::switch`), so nothing is copied or sent and one object costs what it always did.

use egui::Context;
use glam::{Affine3A, Vec3};

use super::BarroApp;
use super::files::{Loaded, Placed};
use crate::history::History;
use crate::journal;
use crate::io::snapshot::PageCache;
use crate::io::Props;
use crate::mesh::{Bounds, SculptMesh};
use crate::objects::{Deleted, Object, Objects, Show, Slot};
use crate::renderer::Draw;

/// What the scene says about the file's props, and back.
pub(super) fn apply_props(o: &mut Object, p: &Props) {
    o.visible = p.visible;
    o.locked = p.locked;
    o.ghost = p.ghost;
    o.transform = Affine3A::from_cols_array(&p.transform);
}

fn mesh_in<'a>(objs: &'a Objects, mesh: &'a SculptMesh, i: usize) -> &'a SculptMesh {
    if i == objs.active { mesh } else { &objs.list[i].parked.as_ref().expect("an object that isn't active is parked").mesh }
}

/// The box round a mesh once it's placed in the scene by `m`.
pub(super) fn placed_bounds(mesh: &SculptMesh, m: Affine3A) -> Bounds {
    let b = mesh.bounds();
    if m.abs_diff_eq(Affine3A::IDENTITY, 1e-7) {
        return b;
    }
    Bounds::of((0..8).map(|k| m.transform_point3(Vec3::new(if k & 1 == 0 { b.min.x } else { b.max.x }, if k & 2 == 0 { b.min.y } else { b.max.y }, if k & 4 == 0 { b.min.z } else { b.max.z }))))
}

/// The box round every object that shows (the active one's mesh is passed in, since it lives in the window).
pub(super) fn bounds(objs: &Objects, mesh: &SculptMesh, active: Affine3A) -> Bounds {
    let placed = |i: usize| placed_bounds(mesh_in(objs, mesh, i), if i == objs.active { active } else { objs.list[i].transform });
    if !objs.many() {
        return placed(objs.active);
    }
    let shown: Vec<Bounds> = (0..objs.len()).filter(|&i| objs.show(i) != Show::Hidden).map(placed).collect();
    if shown.is_empty() {
        return placed(objs.active);
    }
    shown.iter().fold(Bounds::EMPTY, |b, x| Bounds { min: b.min.min(x.min), max: b.max.max(x.max) })
}

/// How far from `centre` the objects that show reach.
pub(super) fn fit_radius(objs: &Objects, mesh: &SculptMesh, active: Affine3A, centre: Vec3) -> f32 {
    let reach = |i: usize| {
        let m = if i == objs.active { active } else { objs.list[i].transform };
        mesh_in(objs, mesh, i).fit_radius(m.inverse().transform_point3(centre)) * m.matrix3.x_axis.length()
    };
    (0..objs.len()).filter(|&i| objs.show(i) != Show::Hidden).map(reach).fold(0.0, f32::max).max(1e-3)
}

impl BarroApp {
    pub(super) fn new_history(&self) -> History {
        let ctx = self.egui_ctx.clone();
        History::new(self.undo_settings.budget(), move || ctx.request_repaint())
    }

    pub(super) fn new_slot(&self, mesh: SculptMesh, pos_cache: PageCache<Vec3>) -> Slot {
        Slot { mesh, level: 0, history: self.new_history(), pos_cache, mask_cache: PageCache::default(), mask_epoch: 0, layer_cache: Default::default() }
    }

    /// Why another object can't be made the one in hand right now, if it can't.
    pub(super) fn switch_blocked(&self) -> Option<&'static str> {
        if self.active.is_some() || self.nav.is_some() {
            Some("Finish the stroke first")
        } else if self.history.busy() || self.mask_tools.busy() || self.swapping() || self.layers.busy() || self.remesh_holding() {
            Some("Wait for this object to finish rebuilding")
        } else {
            None
        }
    }

    fn swap_slot(&mut self, slot: &mut Slot) {
        std::mem::swap(&mut self.mesh, &mut slot.mesh);
        std::mem::swap(&mut self.level, &mut slot.level);
        std::mem::swap(&mut self.history, &mut slot.history);
        std::mem::swap(&mut self.files.pos_cache, &mut slot.pos_cache);
        std::mem::swap(&mut self.files.mask_cache, &mut slot.mask_cache);
        std::mem::swap(&mut self.files.mask_epoch, &mut slot.mask_epoch);
        std::mem::swap(&mut self.files.layer_cache, &mut slot.layer_cache);
    }

    /// Makes object `i` the one the brushes work on. False (and says why) when it can't be now.
    pub(super) fn activate(&mut self, i: usize) -> bool {
        if i == self.objs.active || i >= self.objs.len() {
            return false;
        }
        if let Some(why) = self.switch_blocked() {
            self.files.say(why);
            return false;
        }
        let Some(mut slot) = self.objs.list[i].parked.take() else { return false };
        let prev = self.objs.active;
        self.swap_slot(&mut slot);
        self.objs.list[prev].transform = self.object;
        self.objs.list[prev].parked = Some(slot);
        self.object = self.objs.list[i].transform;
        let (from, to) = (self.objs.list[prev].id, self.objs.list[i].id);
        self.objs.active = i;
        if let Some(r) = &mut self.renderer {
            r.switch(from, to);
            // An object the card hasn't got yet (it was just added, or is still being sent) goes up whole now.
            if !r.has_mesh() {
                self.mesh_new = true;
            }
        }
        self.after_switch();
        true
    }

    /// What was true of the old mesh and isn't of the new one.
    fn after_switch(&mut self) {
        self.dirty = Default::default();
        self.dirty.begin(self.mesh.pos.len());
        self.spare = Default::default();
        self.mask_tools.reset();
        self.sets.reset();
        self.levels.cancel();
        // The dynamic topology's working copy was made for the mesh that left.
        self.dyntopo.topo.stale();
        self.rev += 1;
        self.drawn = None;
    }

    /// The active object, if the brushes may change it; otherwise says why not and returns false.
    pub(super) fn editable(&mut self) -> bool {
        match self.objs.why_not() {
            None => true,
            Some(why) => {
                self.files.say(why);
                false
            }
        }
    }

    /// The objects to draw, solid ones first and then the ghosts.
    pub(super) fn draws(&self) -> Vec<Draw> {
        let active = self.objs.active;
        let mut draws: Vec<Draw> = self.objs.draw_order().into_iter().map(|(i, show)| Draw { id: (i != active).then(|| self.objs.list[i].id), ghost: show == Show::Ghost, model: glam::Mat4::from(self.transform_of(i)) }).collect();
        // The scale figures, if any are on, are ghosts after the rest.
        draws.extend(self.figure_draws());
        draws
    }

    /// Where object `i` is in the scene (the active one's is the window's own, which is the live one).
    pub(super) fn transform_of(&self, i: usize) -> Affine3A {
        if i == self.objs.active { self.object } else { self.objs.list[i].transform }
    }

    /// How far along a scene ray object `i` is hit, if it is: the ray goes into the object's own space for the test, and the distance
    /// comes back in the scene's units.
    fn raycast_object(&self, i: usize, origin: Vec3, dir: Vec3) -> Option<f32> {
        let m = self.transform_of(i);
        let inv = m.inverse();
        let scale = m.matrix3.x_axis.length();
        self.mesh_of_object(i).raycast(inv.transform_point3(origin), inv.transform_vector3(dir).normalize()).map(|(t, _)| t * scale)
    }

    pub(super) fn mesh_of_object(&self, i: usize) -> &SculptMesh {
        if i == self.objs.active { &self.mesh } else { &self.objs.list[i].parked.as_ref().expect("an object that isn't active is parked").mesh }
    }

    /// The nearest object a ray reaches among those that show solid, and how far along the ray.
    pub(super) fn pick_object(&self, origin: Vec3, dir: Vec3) -> Option<(usize, f32)> {
        (0..self.objs.len()).filter(|&i| self.objs.reachable(i)).filter_map(|i| self.raycast_object(i, origin, dir).map(|t| (i, t))).min_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// Whether an object other than the active one is nearer along this ray than `t`, so the clay at `t` isn't what shows there.
    pub(super) fn covered_by_other(&self, origin: Vec3, dir: Vec3, t: f32) -> bool {
        (0..self.objs.len()).filter(|&i| i != self.objs.active && self.objs.reachable(i)).any(|i| self.raycast_object(i, origin, dir).is_some_and(|o| o < t))
    }

    /// The box round every object that shows, for framing and for the view's pivot.
    pub(super) fn scene_bounds(&self) -> Bounds {
        bounds(&self.objs, &self.mesh, self.object)
    }

    pub(super) fn tris_of_object(&self, i: usize) -> usize {
        self.mesh_of_object(i).tris.len()
    }

    /// Whether any object has face sets to tint.
    pub(super) fn any_sets(&self) -> bool {
        self.mesh.sets.any() || self.objs.list.iter().any(|o| o.parked.as_ref().is_some_and(|s| s.mesh.sets.any()))
    }

    /// Opens a file's objects: the one in hand is in the window already, the others are parked in the file's order.
    pub(super) fn assemble_scene(&mut self, object: String, props: &Props, at: usize, others: Vec<Placed>, folders: &[crate::io::FolderProps]) {
        if let Some(r) = &mut self.renderer {
            r.clear_parked();
        }
        let total = others.len() + 1;
        let mut list: Vec<Option<Object>> = (0..total).map(|_| None).collect();
        let mut member: Vec<(u64, Option<u32>)> = Vec::with_capacity(total);
        let mut mine = self.objs.blank(object, None);
        apply_props(&mut mine, props);
        member.push((mine.id, props.folder));
        self.object = mine.transform;
        list[at.min(total - 1)] = Some(mine);
        for p in others {
            let slot = self.new_slot(p.mesh, p.pos_cache);
            let mut o = self.objs.blank(p.name, Some(slot));
            apply_props(&mut o, &p.props);
            member.push((o.id, p.props.folder));
            if let Some(place) = list.get_mut(p.at) {
                *place = Some(o);
            }
        }
        let active = list.iter().position(|o| o.as_ref().is_some_and(|o| o.parked.is_none())).unwrap_or(0);
        self.objs.set_all(list.into_iter().flatten().collect(), active);
        self.objs.set_folders(folders, &member);
        self.pending = None;
    }

    /// A model read from a file joins the scene as a new object (or several, from a project of its own), and the first becomes the one in hand.
    pub(super) fn import_loaded(&mut self, l: Loaded) -> usize {
        let mut all: Vec<(usize, String, Props, SculptMesh, PageCache<Vec3>)> = l.others.into_iter().map(|p| (p.at, p.name, p.props, p.mesh, p.pos_cache)).collect();
        all.push((l.at, l.object, l.props, l.mesh, l.pos_cache));
        all.sort_by_key(|a| a.0);
        let base = self.objs.active + 1;
        let count = all.len();
        let before = self.pick_now();
        let mut ids = Vec::with_capacity(count);
        for (k, (_, name, props, mesh, pos_cache)) in all.into_iter().enumerate() {
            let slot = self.new_slot(mesh, pos_cache);
            let at = self.objs.add_at(base + k, &name, slot);
            // It comes in solid and unlocked, whatever the project it came from had; where it sits is its own.
            self.objs.list[at].transform = Affine3A::from_cols_array(&props.transform);
            ids.push(self.objs.list[at].id);
        }
        self.pending = Some(self.objs.list[base].id);
        self.note_added(ids, before);
        self.files.changed();
        count
    }

    /// Once a frame, with the card at hand: parked objects that the card hasn't got are sent over a slice a frame, and an
    /// object that was asked for is made the active one once its points are there.
    pub(super) fn scene_upkeep(&mut self, rs: &eframe::egui_wgpu::RenderState, ctx: &Context) {
        let Some(r) = self.renderer.as_mut() else { return };
        let mut more = false;
        let parked: Vec<usize> = (0..self.objs.len()).filter(|&i| i != self.objs.active).collect();
        // A job that brings several objects at once (nine joints cut in one go) must not put them all on the card in one frame: one object is
        // begun a frame, and the slices sent a frame are shared between those under way, so the window's frame costs what one object does.
        let (mut begun, mut budget) = (false, crate::renderer::STREAM_BYTES);
        for i in parked {
            let id = self.objs.list[i].id;
            let Some(slot) = &self.objs.list[i].parked else { continue };
            if !r.knows(id) {
                if begun {
                    more = true;
                    continue;
                }
                begun = true;
                // Big ones come a slice a frame, so the view keeps turning while they do.
                if slot.mesh.tris.len() > 50_000 {
                    r.park_stream(&rs.device, id, &slot.mesh);
                } else {
                    r.park_mesh(&rs.device, &rs.queue, id, &slot.mesh);
                }
                self.drawn = None;
            }
            if r.parked_streaming(id) {
                if budget == 0 {
                    more = true;
                    continue;
                }
                if !r.pump_parked(&rs.device, &rs.queue, id, &slot.mesh, budget) {
                    more = true;
                }
                budget = budget.saturating_sub(r.last_upload.max(1));
                self.drawn = None;
            }
        }
        if more {
            ctx.request_repaint();
        }
        if let Some(id) = self.pending {
            match self.objs.index_of(id) {
                Some(i) if i == self.objs.active => self.pending = None,
                Some(i) => {
                    // Wait until its points are on the card, so the view never shows the new object missing.
                    let there = self.renderer.as_ref().is_some_and(|r| r.knows(id) && !r.parked_streaming(id));
                    if there && self.switch_blocked().is_none() {
                        self.pending = None;
                        self.activate(i);
                    } else {
                        ctx.request_repaint();
                    }
                }
                None => self.pending = None,
            }
        }
    }

    /// A piece cut off the active object becomes an object of its own, next to it. The one in hand stays in hand.
    pub(super) fn add_piece(&mut self, name: &str, mesh: SculptMesh, pos_cache: PageCache<Vec3>) -> u64 {
        let slot = self.new_slot(mesh, pos_cache);
        let at = self.objs.add(name, slot);
        self.objs.list[at].transform = self.object;
        self.files.changed();
        self.objs.list[at].id
    }

    /// Starts a copy of object `i`, which joins the scene when a worker has built it.
    pub(super) fn duplicate_object(&mut self, ctx: &Context, i: usize) {
        if i >= self.objs.len() {
            return;
        }
        let from = &self.objs.list[i];
        let (visible, ghost, transform) = (from.visible, from.ghost, if i == self.objs.active { self.object } else { from.transform });
        let name = format!("{} copy", from.name);
        self.prim_copy(ctx, i, name, visible, ghost, transform);
    }

    /// Deletes object `i`, as a step of the scene's undo; it is held so undo (or **Bring back**) can put it back.
    pub(super) fn delete_object(&mut self, i: usize) {
        if self.objs.len() < 2 || i >= self.objs.len() {
            return;
        }
        let before = self.pick_now();
        let id = self.objs.list[i].id;
        if self.hold_object(id, true) {
            self.objs.journal.note(journal::Mark::Removed { object: id, before }, self.pick_now());
        }
    }

    /// Takes object `id` out of the scene and holds it (`deleted`: by hand, so the panel offers it back). The one in
    /// hand hands over to a neighbour first. False if it can't go now (the last object, or one that can't be let go of yet).
    pub(super) fn hold_object(&mut self, id: u64, deleted: bool) -> bool {
        let Some(i) = self.objs.index_of(id) else { return false };
        if self.objs.len() < 2 {
            return false;
        }
        if let Some(why) = self.switch_blocked() {
            self.files.say(why);
            return false;
        }
        if i == self.objs.active && !self.activate(self.objs.neighbour(i)) {
            return false;
        }
        let Some(at) = self.objs.index_of(id) else { return false };
        let object = self.objs.list.remove(at);
        if self.objs.active > at {
            self.objs.active -= 1;
        }
        if let Some(r) = &mut self.renderer {
            r.forget(id);
        }
        self.objs.selected.retain(|s| *s != id);
        if self.pending == Some(id) {
            self.pending = None;
        }
        self.objs.trash.push(Deleted { at, object, deleted });
        if self.objs.trash.len() > crate::objects::HELD_MAX {
            self.objs.trash.remove(0);
        }
        self.objs.normalise();
        self.drawn = None;
        self.files.changed();
        true
    }

    /// Puts a held object back where it was; it is taken in hand once the card has it. False if it isn't held.
    pub(super) fn unhold_object(&mut self, id: u64) -> bool {
        let Some(k) = self.objs.trash.iter().rposition(|d| d.object.id == id) else { return false };
        let Deleted { at, object, .. } = self.objs.trash.remove(k);
        let at = at.min(self.objs.len());
        self.pending = Some(object.id);
        self.objs.journal.expect(self.pending);
        self.objs.list.insert(at, object);
        if self.objs.active >= at {
            self.objs.active += 1;
        }
        self.objs.normalise();
        self.drawn = None;
        self.files.changed();
        true
    }

    /// Objects came into the scene: one step of the scene's undo, which takes them out again. `before` is the pick as it
    /// was before they came; the first of them is the one taken in hand.
    pub(super) fn note_added(&mut self, objects: Vec<u64>, before: journal::Pick) {
        if !objects.is_empty() {
            // The first is taken in hand once the card has it (or soon after): that is part of its coming in.
            let (now, first) = (self.pick_now(), objects[0]);
            self.objs.journal.note(journal::Mark::Added { objects, before }, now);
            self.objs.journal.expect(Some(first));
        }
    }

    /// **Bring back**: puts back the object deleted last, as a step of the scene's undo.
    pub(super) fn restore_object(&mut self) {
        let Some(id) = self.objs.trash.iter().rev().find(|d| d.deleted).map(|d| d.object.id) else { return };
        let before = self.pick_now();
        if self.unhold_object(id) {
            self.note_added(vec![id], before);
        }
    }

    /// What the Objects panel asked for.
    pub(super) fn objects_actions(&mut self, ctx: &Context, actions: Vec<crate::objpanel::Action>) {
        use crate::objpanel::Action;
        for a in actions {
            match a {
                Action::Activate(i) => {
                    self.activate(i);
                }
                Action::Mirror(i, axis, world) => self.mirror_object(ctx, i, axis, world),
                Action::Merge => self.merge_picked(ctx),
                Action::JoinSurface(id) => self.boolean.offer_join(id),
                Action::FitLids(id) => self.lids_offer(id),
                Action::Group => self.group_picked(),
                Action::Ungroup(f) => self.arrange("Take objects out of a folder", |objs| {
                    objs.ungroup(f);
                    true
                }),
                Action::Relocate { ids, before, folder, carry } => self.arrange(if folder.is_some() && before.is_none() { "Put in a folder" } else { "Move objects" }, |objs| objs.relocate(&ids, before, folder, carry)),
                Action::Delete(i) => self.delete_object(i),
                Action::Duplicate(i) => self.duplicate_object(ctx, i),
                Action::Move(i, down) => self.arrange("Move an object", |objs| {
                    objs.shift(i, down);
                    objs.normalise();
                    true
                }),
                Action::Restore => self.restore_object(),
                Action::Import => self.import_pick(ctx),
                Action::AddPicture => self.refs_add = true,
                Action::Shape(kind, replace) => self.prim_chosen(ctx, kind, replace, None),
                Action::Boolean => self.boolean.open = true,
                // Ctrl+click picks objects in the panel; while the Boolean panel is open it also names the second.
                Action::Second(i) => {
                    if let (true, Some(o)) = (self.boolean.open, self.objs.list.get(i)) {
                        self.boolean.pick(o.id);
                    }
                }
                Action::Changed => {
                    self.drawn = None;
                    self.files.changed();
                }
            }
        }
    }
}

impl BarroApp {
    /// `BARRO_BENCH_OBJECTS=<n>`: the bench's scene has n objects at its level, side by side, so the draw can be timed with several.
    pub(super) fn bench_objects(&mut self, n: usize, level: u32) {
        for k in 1..n {
            let mut mesh = SculptMesh::icosphere(level, 1.0);
            let shift = Vec3::new(2.1 * ((k + 1) / 2) as f32 * if k % 2 == 1 { 1.0 } else { -1.0 }, 0.0, 0.0);
            let moved: Vec<Vec3> = mesh.pos.iter().map(|p| *p + shift).collect();
            mesh.set_positions(moved);
            let pos_cache = PageCache::build(&mesh.pos);
            let slot = self.new_slot(mesh, pos_cache);
            let name = format!("Sphere {}", k + 1);
            self.objs.push_parked(name, slot);
        }
        // The camera stays framed on the first sphere, which the bench's strokes are aimed at; the others sit in view to either side of it.
    }
}
