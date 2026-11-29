//! The scene: several objects, each its own mesh, and which of them shows, is worked on, is locked or is ghosted.
//!
//! The window keeps working on **one** mesh, in `BarroApp`'s own fields, exactly as it did when there was only
//! one. That one is the active object. Every other object is parked: its mesh, its undo history, its subdivision
//! level and its save caches sit in a [`Slot`] here, and making another object active swaps the two (a few
//! pointer moves, no copying, no upload), so a brush, a mask or a remesh never has to know there is a scene.
//! The card does the same with its buffers (`renderer.rs`), so a parked object stays on screen untouched.
//!
//! Nothing here touches the window or the card, so the rules (what shows, what can be picked) are tested without one.

use glam::Affine3A;

use crate::history::History;
use crate::io::snapshot::PageCache;
use crate::mesh::SculptMesh;

/// How an object is drawn right now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Show {
    /// Opaque, and the brush and the picks can reach it.
    Solid,
    /// Faint, and out of the way: it can't be sculpted or picked (the brush goes through it to what is behind).
    Ghost,
    Hidden,
}

/// What a parked object keeps while another is on the bench. The active object's own are in `BarroApp`.
pub struct Slot {
    pub mesh: SculptMesh,
    pub level: u32,
    pub history: History,
    pub pos_cache: PageCache<glam::Vec3>,
    pub mask_cache: PageCache<f32>,
    pub mask_epoch: u32,
    pub layer_cache: crate::io::snapshot::ChannelCaches,
}

pub struct Object {
    /// Never reused in a session, so the card's buffers can be found by it.
    pub id: u64,
    pub name: String,
    /// The eye.
    pub visible: bool,
    /// While any object is soloed, the soloed ones show and the rest are ghosts.
    pub solo: bool,
    /// Can't be changed: no brush, mask, hide, remesh, levels or sets (it can still be seen, picked and made active).
    pub locked: bool,
    /// Shown faint by hand.
    pub ghost: bool,
    /// Where the object is in the scene. An identity until the move gizmo arrives; local symmetry already follows it.
    pub transform: Affine3A,
    /// The folder it sits in, by the folder's number (`Folder::id`).
    pub folder: Option<u64>,
    /// `None` for the active object.
    pub parked: Option<Slot>,
}

/// A folder in the Objects panel: its objects sit together under it, and its eye, solo and lock work on all of them at once. A folder is only
/// ever a way of holding objects, so one with none in it goes away. (Folders don't nest.)
#[derive(Clone, Debug, PartialEq)]
pub struct Folder {
    pub id: u64,
    pub name: String,
    /// Whether its objects are listed under it in the panel.
    pub open: bool,
    pub visible: bool,
    /// Like an object's solo, and not kept in the project.
    pub solo: bool,
    pub locked: bool,
}

impl Folder {
    fn new(id: u64, name: String) -> Folder {
        Folder { id, name, open: true, visible: true, solo: false, locked: false }
    }
}

/// How the panel is arranged: the order of the objects, which folder each is in, and the folders' names. What a step that moved things
/// about takes back to (`splitlink.rs`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Layout {
    pub order: Vec<u64>,
    pub member: Vec<(u64, Option<u64>)>,
    pub folders: Vec<(u64, String)>,
}

/// A row of the panel as it is listed: a folder's own row, or an object (by its place in the list).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Folder(u64),
    Object(usize),
}

/// A deleted object, kept until the next one is deleted so the Objects panel can bring it back.
pub struct Deleted {
    pub at: usize,
    pub object: Object,
}

pub struct Objects {
    pub list: Vec<Object>,
    pub active: usize,
    next_id: u64,
    pub trash: Option<Deleted>,
    /// The panel asked for this object to be renamed (its row shows a text box until it's done).
    pub renaming: Option<u64>,
    pub folders: Vec<Folder>,
    /// The objects picked in the panel with Ctrl and Shift clicks, for a merge, a mirror or a move into a folder (by number, in no order). Empty
    /// means the object in hand is the one meant.
    pub selected: Vec<u64>,
    /// The folder whose name is being typed.
    pub renaming_folder: Option<u64>,
}

impl Object {
    fn new(id: u64, name: String) -> Object {
        Object { id, name, visible: true, solo: false, locked: false, ghost: false, transform: Affine3A::IDENTITY, folder: None, parked: None }
    }
}

impl Objects {
    /// A scene of one object, which is the active one.
    pub fn new(name: &str) -> Objects {
        Objects { list: vec![Object::new(1, name.to_string())], active: 0, next_id: 2, trash: None, renaming: None, folders: Vec::new(), selected: Vec::new(), renaming_folder: None }
    }

    /// Back to one object (a new sphere or a file opened).
    pub fn reset(&mut self, name: &str) {
        let id = self.take_id();
        self.list = vec![Object::new(id, name.to_string())];
        self.active = 0;
        self.trash = None;
        self.renaming = None;
        self.folders.clear();
        self.selected.clear();
        self.renaming_folder = None;
    }

    /// An object with a fresh id, not yet in the list.
    pub fn blank(&mut self, name: String, slot: Option<Slot>) -> Object {
        let id = self.take_id();
        let mut o = Object::new(id, name);
        o.parked = slot;
        o
    }

    /// Puts a whole new list in place (a file opened).
    pub fn set_all(&mut self, list: Vec<Object>, active: usize) {
        self.active = active.min(list.len().saturating_sub(1));
        self.list = list;
        self.trash = None;
        self.renaming = None;
        self.folders.clear();
        self.selected.clear();
        self.renaming_folder = None;
    }

    /// Sets up the folders a file had: each object by its place in `from`'s list of folders (a place that isn't there is no folder).
    pub fn set_folders(&mut self, from: &[crate::io::FolderProps], member: &[(u64, Option<u32>)]) {
        self.folders.clear();
        let ids: Vec<u64> = from
            .iter()
            .map(|f| {
                let id = self.take_id();
                self.folders.push(Folder { id, name: f.name.clone(), open: f.open, visible: f.visible, solo: false, locked: f.locked });
                id
            })
            .collect();
        for (id, place) in member {
            if let Some(o) = self.list.iter_mut().find(|o| o.id == *id) {
                o.folder = place.and_then(|p| ids.get(p as usize).copied());
            }
        }
        self.normalise();
    }

    /// The folders as a project keeps them, and each object's place among them.
    pub fn folder_props(&self) -> Vec<crate::io::FolderProps> {
        self.folders.iter().map(|f| crate::io::FolderProps { name: f.name.clone(), open: f.open, visible: f.visible, locked: f.locked }).collect()
    }

    pub fn folder_place(&self, i: usize) -> Option<u32> {
        let f = self.list[i].folder?;
        self.folders.iter().position(|x| x.id == f).map(|p| p as u32)
    }

    fn take_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn many(&self) -> bool {
        self.list.len() > 1
    }

    pub fn current(&self) -> &Object {
        &self.list[self.active]
    }

    pub fn current_mut(&mut self) -> &mut Object {
        &mut self.list[self.active]
    }

    pub fn any_solo(&self) -> bool {
        self.list.iter().any(|o| o.solo) || self.folders.iter().any(|f| f.solo)
    }

    pub fn folder(&self, id: u64) -> Option<&Folder> {
        self.folders.iter().find(|f| f.id == id)
    }

    pub fn folder_mut(&mut self, id: u64) -> Option<&mut Folder> {
        self.folders.iter_mut().find(|f| f.id == id)
    }

    /// Object `i`'s own eye, and its folder's.
    pub fn is_on(&self, i: usize) -> bool {
        let o = &self.list[i];
        o.visible && o.folder.and_then(|f| self.folder(f)).is_none_or(|f| f.visible)
    }

    /// Whether object `i` is soloed, by its own switch or its folder's.
    pub fn is_solo(&self, i: usize) -> bool {
        let o = &self.list[i];
        o.solo || o.folder.and_then(|f| self.folder(f)).is_some_and(|f| f.solo)
    }

    /// Whether object `i` is locked, by its own switch or its folder's.
    pub fn is_locked(&self, i: usize) -> bool {
        let o = &self.list[i];
        o.locked || o.folder.and_then(|f| self.folder(f)).is_some_and(|f| f.locked)
    }

    /// How object `i` is drawn.
    pub fn show(&self, i: usize) -> Show {
        let o = &self.list[i];
        let on = self.is_on(i);
        if self.any_solo() {
            if self.is_solo(i) {
                Show::Solid
            } else if on {
                Show::Ghost
            } else {
                Show::Hidden
            }
        } else if !on {
            Show::Hidden
        } else if o.ghost {
            Show::Ghost
        } else {
            Show::Solid
        }
    }

    /// Whether the brush and the picks can reach object `i`.
    pub fn reachable(&self, i: usize) -> bool {
        self.show(i) == Show::Solid
    }

    /// Whether object `i` goes into an export: what's on, or only what's soloed while something is.
    pub fn exported(&self, i: usize) -> bool {
        if self.any_solo() { self.is_solo(i) } else { self.is_on(i) }
    }

    /// Why the active object can't be changed, if it can't.
    pub fn why_not(&self) -> Option<&'static str> {
        self.why_object_not(self.active)
    }

    /// Why object `i` can't be changed, if it can't.
    pub fn why_object_not(&self, i: usize) -> Option<&'static str> {
        if self.is_locked(i) {
            Some(if self.list[i].locked { "This object is locked. Unlock it in the Objects panel to work on it." } else { "This object's folder is locked. Unlock the folder in the Objects panel to work on it." })
        } else if self.show(i) == Show::Ghost {
            Some("This object is ghosted. Show it solid in the Objects panel to work on it.")
        } else if self.show(i) == Show::Hidden {
            Some("This object is hidden. Show it in the Objects panel to work on it.")
        } else {
            None
        }
    }

    /// A name no other object has: "Sphere", then "Sphere 2", "Sphere 3".
    pub fn unique_name(&self, wanted: &str) -> String {
        let base = wanted.trim();
        let base = if base.is_empty() { "Object" } else { base };
        let taken = |n: &str| self.list.iter().any(|o| o.name == n);
        if !taken(base) {
            return base.to_string();
        }
        // "Sphere 2" asked for again goes on from 3, not to "Sphere 2 2".
        let stem = base.rsplit_once(' ').filter(|(_, n)| n.parse::<u32>().is_ok()).map_or(base, |(s, _)| s);
        (2..).map(|n| format!("{stem} {n}")).find(|n| !taken(n)).unwrap()
    }

    /// Adds an object after the active one, parked with this slot. The caller makes it active if that's wanted.
    pub fn add(&mut self, name: &str, slot: Slot) -> usize {
        self.add_at(self.active + 1, name, slot)
    }

    /// Adds an object at this place in the list (the end if it's past it).
    pub fn add_at(&mut self, at: usize, name: &str, slot: Slot) -> usize {
        let name = self.unique_name(name);
        let id = self.take_id();
        let mut o = Object::new(id, name);
        o.parked = Some(slot);
        let at = at.min(self.list.len());
        self.list.insert(at, o);
        if at <= self.active {
            self.active += 1;
        }
        // Put in the middle of a folder's objects it would split them, so the list is put in order again, and the place it ends up is the answer.
        self.normalise();
        self.index_of(id).unwrap_or(at)
    }

    /// The object to make active when object `i` is about to go: the one above it, or the one below if it's the first.
    pub fn neighbour(&self, i: usize) -> usize {
        if i > 0 { i - 1 } else { 1.min(self.len().saturating_sub(1)) }
    }

    /// Adds an object at the end of the list, parked (the bench's extra objects).
    pub fn push_parked(&mut self, name: String, slot: Slot) {
        let o = self.blank(name, Some(slot));
        self.list.push(o);
    }

    /// Renames, keeping names apart.
    pub fn rename(&mut self, i: usize, name: &str) {
        let old = std::mem::take(&mut self.list[i].name);
        let new = self.unique_name(name);
        self.list[i].name = if name.trim().is_empty() { old } else { new };
    }

    /// Soloing one clears the others, unless `many` (Ctrl in the panel) adds it to them.
    pub fn set_solo(&mut self, i: usize, on: bool, many: bool) {
        if on && !many {
            for o in &mut self.list {
                o.solo = false;
            }
        }
        self.list[i].solo = on;
    }

    /// The index of the object with this id.
    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.list.iter().position(|o| o.id == id)
    }

    /// Moves object `i` one place up or down the list, keeping the active one active.
    pub fn shift(&mut self, i: usize, down: bool) {
        let j = if down { i + 1 } else { i.wrapping_sub(1) };
        if j >= self.list.len() {
            return;
        }
        self.list.swap(i, j);
        if self.active == i {
            self.active = j;
        } else if self.active == j {
            self.active = i;
        }
    }

    /// The panel's rows top to bottom: a folder's own row ahead of its objects, and its objects only while it is open.
    pub fn rows(&self) -> Vec<Row> {
        let mut out = Vec::with_capacity(self.list.len() + self.folders.len());
        let mut last = None;
        for (i, o) in self.list.iter().enumerate() {
            let f = o.folder.filter(|f| self.folder(*f).is_some());
            if f != last {
                if let Some(f) = f {
                    out.push(Row::Folder(f));
                }
                last = f;
            }
            if f.is_none_or(|f| self.folder(f).is_some_and(|f| f.open)) {
                out.push(Row::Object(i));
            }
        }
        out
    }

    /// The places in the list of the objects in this folder.
    pub fn members(&self, folder: u64) -> Vec<usize> {
        (0..self.list.len()).filter(|&i| self.list[i].folder == Some(folder)).collect()
    }

    /// Puts the list in order again after a change: a folder's objects together, at the place of its first one, folders with nothing in them
    /// gone, and the active object still the active one. The picked objects that are gone are let go.
    pub fn normalise(&mut self) {
        let active = self.list.get(self.active).map(|o| o.id);
        let known: Vec<u64> = self.folders.iter().map(|f| f.id).collect();
        for o in &mut self.list {
            if o.folder.is_some_and(|f| !known.contains(&f)) {
                o.folder = None;
            }
        }
        let old = std::mem::take(&mut self.list);
        let mut order: Vec<usize> = Vec::with_capacity(old.len());
        let mut done: Vec<u64> = Vec::new();
        for (k, o) in old.iter().enumerate() {
            match o.folder {
                None => order.push(k),
                Some(f) if !done.contains(&f) => {
                    done.push(f);
                    order.extend((k..old.len()).filter(|&k2| old[k2].folder == Some(f)));
                }
                Some(_) => {}
            }
        }
        let mut slots: Vec<Option<Object>> = old.into_iter().map(Some).collect();
        self.list = order.into_iter().filter_map(|k| slots[k].take()).collect();
        // The folders are listed as they stand in the panel, and one with nothing in it goes.
        let mut folders = std::mem::take(&mut self.folders);
        self.folders = done.iter().filter_map(|id| folders.iter().position(|f| f.id == *id).map(|p| folders.remove(p))).collect();
        if let Some(id) = active {
            self.active = self.index_of(id).unwrap_or(0);
        }
        let list = &self.list;
        self.selected.retain(|id| list.iter().any(|o| o.id == *id));
        if self.renaming_folder.is_some_and(|f| self.folder(f).is_none()) {
            self.renaming_folder = None;
        }
    }

    /// A folder name no other folder has: "Folder", then "Folder 2".
    fn unique_folder_name(&self, wanted: &str) -> String {
        let base = wanted.trim();
        let base = if base.is_empty() { "Folder" } else { base };
        let taken = |n: &str| self.folders.iter().any(|f| f.name == n);
        if !taken(base) {
            return base.to_string();
        }
        let stem = base.rsplit_once(' ').filter(|(_, n)| n.parse::<u32>().is_ok()).map_or(base, |(s, _)| s);
        (2..).map(|n| format!("{stem} {n}")).find(|n| !taken(n)).unwrap()
    }

    pub fn rename_folder(&mut self, id: u64, name: &str) {
        if name.trim().is_empty() {
            return;
        }
        let unique = self.folders.iter().filter(|f| f.id != id).all(|f| f.name != name.trim());
        let name = if unique { name.trim().to_string() } else { self.unique_folder_name(name) };
        if let Some(f) = self.folder_mut(id) {
            f.name = name;
        }
    }

    /// The objects these numbers name go into a new folder, which sits where the first of them did. Objects already in a folder leave it.
    /// `None` when none of them are in the list.
    pub fn group(&mut self, ids: &[u64], name: &str) -> Option<u64> {
        if !self.list.iter().any(|o| ids.contains(&o.id)) {
            return None;
        }
        let id = self.take_id();
        let name = self.unique_folder_name(name);
        self.folders.push(Folder::new(id, name));
        for o in &mut self.list {
            if ids.contains(&o.id) {
                o.folder = Some(id);
            }
        }
        self.normalise();
        Some(id)
    }

    /// The folder goes and its objects stay where they are, loose.
    pub fn ungroup(&mut self, id: u64) {
        for o in &mut self.list {
            if o.folder == Some(id) {
                o.folder = None;
            }
        }
        self.folders.retain(|f| f.id != id);
        self.normalise();
    }

    /// Moves these objects (in the order they are in the list) to just before the object `before`, or to the end of the list, and puts them
    /// in `folder` (or out of every folder). Returns whether anything changed.
    pub fn relocate(&mut self, ids: &[u64], before: Option<u64>, folder: Option<u64>) -> bool {
        let folder = folder.filter(|f| self.folder(*f).is_some());
        let was = self.layout();
        let mut moving: Vec<Object> = Vec::new();
        let mut at = self.list.iter().position(|o| Some(o.id) == before);
        // Asked to go before one of themselves: go before the next that isn't.
        while let Some(k) = at {
            if !ids.contains(&self.list[k].id) {
                break;
            }
            at = (k + 1 < self.list.len()).then_some(k + 1);
        }
        let before = at.map(|k| self.list[k].id);
        let active = self.list.get(self.active).map(|o| o.id);
        let mut keep = Vec::with_capacity(self.list.len());
        for o in std::mem::take(&mut self.list) {
            if ids.contains(&o.id) { moving.push(o) } else { keep.push(o) }
        }
        let place = before.and_then(|b| keep.iter().position(|o| o.id == b)).unwrap_or(keep.len());
        for o in &mut moving {
            o.folder = folder;
        }
        keep.splice(place..place, moving);
        self.list = keep;
        self.active = active.and_then(|id| self.index_of(id)).unwrap_or(0);
        self.normalise();
        self.layout() != was
    }

    /// How things are arranged now.
    pub fn layout(&self) -> Layout {
        Layout { order: self.list.iter().map(|o| o.id).collect(), member: self.list.iter().map(|o| (o.id, o.folder)).collect(), folders: self.folders.iter().map(|f| (f.id, f.name.clone())).collect() }
    }

    /// Arranges things as they were (an undo or a redo of a step that moved them): objects that have come and gone since are left where they fit.
    pub fn restore(&mut self, to: &Layout) {
        self.folders.retain(|f| to.folders.iter().any(|(id, _)| *id == f.id));
        for (id, name) in &to.folders {
            match self.folder_mut(*id) {
                Some(f) => f.name = name.clone(),
                None => self.folders.push(Folder::new(*id, name.clone())),
            }
        }
        for o in &mut self.list {
            if let Some((_, f)) = to.member.iter().find(|(id, _)| *id == o.id) {
                o.folder = *f;
            }
        }
        let active = self.list.get(self.active).map(|o| o.id);
        let place = |id: u64| to.order.iter().position(|x| *x == id).unwrap_or(usize::MAX);
        self.list.sort_by_key(|o| place(o.id));
        self.active = active.and_then(|id| self.index_of(id)).unwrap_or(0);
        self.normalise();
    }

    /// The objects an action is meant for, in the list's order: the ones picked, or the one in hand when none are.
    pub fn targets(&self) -> Vec<u64> {
        if self.selected.is_empty() {
            return vec![self.current().id];
        }
        self.list.iter().filter(|o| self.selected.contains(&o.id)).map(|o| o.id).collect()
    }

    /// Ctrl click: picks or lets go of one. With nothing picked yet the object in hand counts as picked, so Ctrl clicking a second one picks two.
    pub fn toggle_selected(&mut self, id: u64) {
        if self.selected.is_empty() {
            self.selected.push(self.current().id);
        }
        match self.selected.iter().position(|x| *x == id) {
            Some(p) => {
                self.selected.remove(p);
            }
            None => self.selected.push(id),
        }
    }

    /// Shift click: picks every object listed from `from` to `to` (as the panel lists them, folders' closed objects left out).
    pub fn select_range(&mut self, from: u64, to: u64) {
        let ids: Vec<u64> = self.rows().into_iter().filter_map(|r| if let Row::Object(i) = r { Some(self.list[i].id) } else { None }).collect();
        let (Some(a), Some(b)) = (ids.iter().position(|x| *x == from), ids.iter().position(|x| *x == to)) else { return };
        self.selected = ids[a.min(b)..=a.max(b)].to_vec();
    }

    /// Indices of the objects to draw, solid ones first and the ghosts after (so the ghosts blend over what's solid).
    pub fn draw_order(&self) -> Vec<(usize, Show)> {
        let mut out: Vec<(usize, Show)> = (0..self.list.len()).map(|i| (i, self.show(i))).filter(|(_, s)| *s != Show::Hidden).collect();
        out.sort_by_key(|(_, s)| *s == Show::Ghost);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn three() -> Objects {
        let mut o = Objects::new("Body");
        for n in ["Head", "Hat"] {
            let id = o.take_id();
            let mut x = Object::new(id, n.to_string());
            x.parked = None;
            o.list.push(x);
        }
        o
    }

    #[test]
    fn a_plain_scene_shows_everything_solid() {
        let o = three();
        for i in 0..3 {
            assert_eq!(o.show(i), Show::Solid);
            assert!(o.reachable(i) && o.exported(i));
        }
    }

    #[test]
    fn hiding_ghosting_and_solo_decide_how_an_object_is_drawn() {
        let mut o = three();
        o.list[1].visible = false;
        o.list[2].ghost = true;
        assert_eq!([o.show(0), o.show(1), o.show(2)], [Show::Solid, Show::Hidden, Show::Ghost]);
        assert!(!o.reachable(1) && !o.reachable(2), "a hidden or ghosted object can't be sculpted or picked");
        // Solo: the soloed one is solid even with its eye off, the rest that are on are ghosts, and the rest that are off stay off.
        o.set_solo(1, true, false);
        assert_eq!([o.show(0), o.show(1), o.show(2)], [Show::Ghost, Show::Solid, Show::Ghost]);
        assert!(o.exported(1) && !o.exported(0) && !o.exported(2), "an export while soloing is only what's soloed");
        o.list[0].visible = false;
        assert_eq!(o.show(0), Show::Hidden);
        o.set_solo(1, false, false);
        assert_eq!(o.show(2), Show::Ghost, "its own ghost switch is still on after the solo ends");
    }

    #[test]
    fn soloing_one_clears_the_others_unless_many_are_asked_for() {
        let mut o = three();
        o.set_solo(0, true, false);
        o.set_solo(1, true, false);
        assert!(!o.list[0].solo && o.list[1].solo);
        o.set_solo(2, true, true);
        assert!(o.list[1].solo && o.list[2].solo);
    }

    #[test]
    fn the_draw_order_puts_ghosts_after_solid_objects_and_leaves_hidden_out() {
        let mut o = three();
        o.list[0].ghost = true;
        o.list[1].visible = false;
        assert_eq!(o.draw_order(), vec![(2, Show::Solid), (0, Show::Ghost)]);
    }

    #[test]
    fn names_stay_apart() {
        let mut o = three();
        assert_eq!(o.unique_name("Head"), "Head 2");
        assert_eq!(o.unique_name("Nose"), "Nose");
        assert_eq!(o.unique_name("  "), "Object");
        o.list[1].name = "Head 2".into();
        o.list[0].name = "Head".into();
        assert_eq!(o.unique_name("Head"), "Head 3");
        assert_eq!(o.unique_name("Head 2"), "Head 3", "an asked-for number carries on rather than doubling");
        o.rename(2, "Head");
        assert_eq!(o.list[2].name, "Head 3");
        o.rename(2, "   ");
        assert_eq!(o.list[2].name, "Head 3", "an empty name changes nothing");
        o.rename(2, "Head 3");
        assert_eq!(o.list[2].name, "Head 3", "keeping its own name isn't a clash");
    }

    #[test]
    fn a_locked_ghosted_or_hidden_active_object_says_why_it_can_not_be_worked_on() {
        let mut o = three();
        assert!(o.why_not().is_none());
        o.list[0].locked = true;
        assert!(o.why_not().unwrap().contains("locked"));
        o.list[0].locked = false;
        o.list[0].ghost = true;
        assert!(o.why_not().unwrap().contains("ghosted"));
        o.list[0].ghost = false;
        o.list[0].visible = false;
        assert!(o.why_not().unwrap().contains("hidden"));
    }

    #[test]
    fn moving_an_object_in_the_list_keeps_the_active_one_active() {
        let mut o = three();
        o.active = 1;
        o.shift(1, false);
        assert_eq!((o.active, o.list[0].name.as_str()), (0, "Head"));
        o.shift(0, true);
        assert_eq!((o.active, o.list[1].name.as_str()), (1, "Head"));
        o.shift(2, true);
        o.shift(0, false);
        assert_eq!(o.list.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["Body", "Head", "Hat"]);
    }

    #[test]
    fn deleting_an_object_hands_the_bench_to_a_neighbour() {
        let o = three();
        assert_eq!([o.neighbour(0), o.neighbour(1), o.neighbour(2)], [1, 0, 1]);
    }

    #[test]
    fn adding_before_the_active_object_keeps_it_active() {
        let mut o = three();
        o.active = 2;
        let id = o.take_id();
        let n = Object::new(id, "x".into());
        o.list.insert(1, n);
        o.active += 1;
        assert_eq!(o.list[o.active].name, "Hat");
    }

    fn names(o: &Objects) -> Vec<&str> {
        o.list.iter().map(|x| x.name.as_str()).collect()
    }

    fn five() -> Objects {
        let mut o = three();
        for n in ["Ear", "Eye"] {
            let id = o.take_id();
            o.list.push(Object::new(id, n.to_string()));
        }
        o
    }

    #[test]
    fn grouping_gathers_the_objects_at_the_first_one_and_names_the_folder() {
        let mut o = five();
        let ids: Vec<u64> = [4, 1].iter().map(|&i| o.list[i].id).collect();
        o.active = 4;
        let f = o.group(&ids, "").expect("a folder");
        assert_eq!(names(&o), ["Body", "Head", "Eye", "Hat", "Ear"]);
        assert_eq!(o.members(f), vec![1, 2]);
        assert_eq!(o.folder(f).unwrap().name, "Folder");
        assert_eq!(o.list[o.active].name, "Eye", "the object in hand is still in hand");
        let g = o.group(&[o.list[3].id], "Folder").unwrap();
        assert_eq!(o.folder(g).unwrap().name, "Folder 2");
        assert!(o.group(&[999], "x").is_none());
    }

    #[test]
    fn a_folder_with_nothing_in_it_goes_and_ungrouping_leaves_the_objects_where_they_were() {
        let mut o = five();
        let ids: Vec<u64> = (1..3).map(|i| o.list[i].id).collect();
        let f = o.group(&ids, "Face").unwrap();
        o.ungroup(f);
        assert!(o.folders.is_empty());
        assert_eq!(names(&o), ["Body", "Head", "Hat", "Ear", "Eye"]);
        let f = o.group(&ids, "Face").unwrap();
        // Moving the last one out leaves the folder with one, then with none, and it goes.
        o.relocate(&[ids[0]], None, None);
        assert!(o.folder(f).is_some());
        o.relocate(&[ids[1]], None, None);
        assert!(o.folder(f).is_none() && o.list.iter().all(|x| x.folder.is_none()));
    }

    #[test]
    fn relocating_puts_objects_before_the_one_asked_for_and_in_its_folder() {
        let mut o = five();
        let ids: Vec<u64> = (3..5).map(|i| o.list[i].id).collect();
        let f = o.group(&ids, "Ears").unwrap();
        // Body out of the way, then the head dropped into the folder before the eye.
        let (head, eye) = (o.list[1].id, o.list[o.list.len() - 1].id);
        assert!(o.relocate(&[head], Some(eye), Some(f)));
        assert_eq!(names(&o), ["Body", "Hat", "Ear", "Head", "Eye"]);
        assert_eq!(o.list[3].folder, Some(f));
        // Dropped at the end of the list and out of every folder.
        assert!(o.relocate(&[head], None, None));
        assert_eq!(names(&o), ["Body", "Hat", "Ear", "Eye", "Head"]);
        // Asking for the place it is in changes nothing.
        assert!(!o.relocate(&[head], None, None));
        // Before one of the moving ones means before the next that isn't.
        let (hat, ear) = (o.list[1].id, o.list[2].id);
        assert!(o.relocate(&[hat, ear], Some(hat), None));
        assert_eq!(names(&o), ["Body", "Hat", "Ear", "Eye", "Head"]);
        assert_eq!(o.list[2].folder, None, "it left the folder it was dropped out of");
    }

    #[test]
    fn a_folder_moves_as_one_block_and_the_active_object_stays_active() {
        let mut o = five();
        let ids: Vec<u64> = (1..3).map(|i| o.list[i].id).collect();
        let f = o.group(&ids, "Face").unwrap();
        o.active = 2;
        let eye = o.list[4].id;
        o.relocate(&ids, Some(eye), Some(f));
        assert_eq!(names(&o), ["Body", "Ear", "Head", "Hat", "Eye"]);
        assert_eq!(o.list[o.active].name, "Hat");
        assert_eq!(o.members(f), vec![2, 3]);
        let rows = o.rows();
        assert_eq!(rows, vec![Row::Object(0), Row::Object(1), Row::Folder(f), Row::Object(2), Row::Object(3), Row::Object(4)]);
    }

    #[test]
    fn a_closed_folder_lists_no_objects_and_its_eye_hides_them_all() {
        let mut o = five();
        let ids: Vec<u64> = (1..3).map(|i| o.list[i].id).collect();
        let f = o.group(&ids, "Face").unwrap();
        o.folder_mut(f).unwrap().open = false;
        let rows = o.rows();
        assert_eq!(rows, vec![Row::Object(0), Row::Folder(f), Row::Object(3), Row::Object(4)], "the folder's row stands for its two");
        o.folder_mut(f).unwrap().visible = false;
        assert_eq!([o.show(0), o.show(1), o.show(2), o.show(3)], [Show::Solid, Show::Hidden, Show::Hidden, Show::Solid]);
        assert!(o.exported(0) && !o.exported(1));
        assert!(o.why_object_not(1).unwrap().contains("hidden"));
    }

    #[test]
    fn a_folder_solo_and_lock_work_on_everything_in_it() {
        let mut o = five();
        let ids: Vec<u64> = (1..3).map(|i| o.list[i].id).collect();
        let f = o.group(&ids, "Face").unwrap();
        o.folder_mut(f).unwrap().solo = true;
        assert_eq!([o.show(0), o.show(1), o.show(2), o.show(3)], [Show::Ghost, Show::Solid, Show::Solid, Show::Ghost]);
        assert!(o.exported(1) && !o.exported(0));
        o.folder_mut(f).unwrap().solo = false;
        o.folder_mut(f).unwrap().locked = true;
        assert!(o.is_locked(1) && o.is_locked(2) && !o.is_locked(0));
        assert!(o.why_object_not(2).unwrap().contains("folder is locked"));
        o.list[0].locked = true;
        assert!(o.why_object_not(0).unwrap().contains("object is locked"));
    }

    #[test]
    fn the_layout_goes_back_and_forward() {
        let mut o = five();
        let before = o.layout();
        let ids: Vec<u64> = [4, 1].iter().map(|&i| o.list[i].id).collect();
        o.group(&ids, "Face");
        let after = o.layout();
        assert_ne!(before, after);
        o.restore(&before);
        assert_eq!(o.layout(), before);
        assert!(o.folders.is_empty());
        o.restore(&after);
        assert_eq!(o.layout(), after);
        assert_eq!(o.folders.len(), 1);
    }

    #[test]
    fn picking_with_ctrl_and_shift_and_what_actions_are_meant_for() {
        let mut o = five();
        assert_eq!(o.targets(), vec![o.list[0].id], "nothing picked means the object in hand");
        let ids: Vec<u64> = o.list.iter().map(|x| x.id).collect();
        o.toggle_selected(ids[3]);
        assert_eq!(o.targets(), vec![ids[0], ids[3]], "the first Ctrl click counts the object in hand too");
        o.toggle_selected(ids[0]);
        assert_eq!(o.targets(), vec![ids[3]]);
        o.select_range(ids[1], ids[4]);
        assert_eq!(o.targets(), ids[1..].to_vec());
        o.select_range(ids[4], ids[2]);
        assert_eq!(o.targets(), ids[2..].to_vec());
        // Folders' closed objects are skipped by a range, and a picked object that goes is let go.
        let f = o.group(&[ids[2], ids[3]], "Face").unwrap();
        o.folder_mut(f).unwrap().open = false;
        o.select_range(ids[1], ids[4]);
        assert_eq!(o.targets(), vec![ids[1], ids[4]]);
        o.list.retain(|x| x.id != ids[4]);
        o.normalise();
        assert_eq!(o.targets(), vec![ids[1]]);
    }

    #[test]
    fn folder_names_stay_apart() {
        let mut o = five();
        let a = o.group(&[o.list[0].id], "Face").unwrap();
        let b = o.group(&[o.list[1].id], "Hands").unwrap();
        o.rename_folder(b, "Face");
        assert_eq!(o.folder(b).unwrap().name, "Face 2");
        o.rename_folder(b, "   ");
        assert_eq!(o.folder(b).unwrap().name, "Face 2");
        o.rename_folder(a, "Face");
        assert_eq!(o.folder(a).unwrap().name, "Face");
    }

    #[test]
    fn an_object_added_in_the_middle_of_a_folder_does_not_split_it() {
        let mut o = five();
        let ids: Vec<u64> = (1..4).map(|i| o.list[i].id).collect();
        let f = o.group(&ids, "Face").unwrap();
        o.active = 1;
        let at = o.add("Piece", Slot { mesh: crate::mesh::SculptMesh::icosphere(1, 1.0), level: 0, history: crate::history::History::new(1 << 20, || {}), pos_cache: Default::default(), mask_cache: Default::default(), mask_epoch: 0, layer_cache: Default::default() });
        assert_eq!(o.list[at].name, "Piece");
        assert_eq!(o.members(f), vec![1, 2, 3], "the folder's objects are still together");
        assert_eq!(o.rows().iter().filter(|r| matches!(r, Row::Folder(_))).count(), 1);
        assert_eq!(o.list[o.active].name, "Head");
    }

    #[test]
    fn folders_go_to_a_project_and_come_back_by_their_place() {
        let mut o = five();
        let ids: Vec<u64> = (1..3).map(|i| o.list[i].id).collect();
        let f = o.group(&ids, "Face").unwrap();
        o.folder_mut(f).unwrap().open = false;
        o.folder_mut(f).unwrap().locked = true;
        let props = o.folder_props();
        let places: Vec<(u64, Option<u32>)> = (0..o.len()).map(|i| (o.list[i].id, o.folder_place(i))).collect();
        assert_eq!(places.iter().filter(|p| p.1 == Some(0)).count(), 2);
        let mut back = five();
        let same: Vec<(u64, Option<u32>)> = back.list.iter().map(|x| x.id).zip(places.iter().map(|p| p.1)).collect();
        back.set_folders(&props, &same);
        assert_eq!(back.folders.len(), 1);
        assert_eq!((back.folders[0].name.as_str(), back.folders[0].open, back.folders[0].locked, back.folders[0].solo), ("Face", false, true, false));
        assert_eq!(back.members(back.folders[0].id), vec![1, 2]);
        // A place that isn't there is no folder.
        let mut odd = five();
        let bad: Vec<(u64, Option<u32>)> = odd.list.iter().map(|x| (x.id, Some(7))).collect();
        odd.set_folders(&props, &bad);
        assert!(odd.folders.is_empty() && odd.list.iter().all(|x| x.folder.is_none()));
    }
}
