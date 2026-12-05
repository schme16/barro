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

/// A folder in the Objects panel: its objects sit together under it, and its eye, solo, lock and ghost work on all of them at once, the ones in
/// folders inside it too. A folder is only ever a way of holding objects, so one with none in it (none anywhere inside it) goes away.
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
    /// Draws everything in it faint, like an object's own ghost switch.
    pub ghost: bool,
    /// The folder it sits in, if it is inside another.
    pub parent: Option<u64>,
}

impl Folder {
    fn new(id: u64, name: String) -> Folder {
        Folder { id, name, open: true, visible: true, solo: false, locked: false, ghost: false, parent: None }
    }
}

/// How the panel is arranged: the order of the objects, which folder each is in, and the folders' names. What a step that moved things
/// about takes back to (`splitlink.rs`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Layout {
    pub order: Vec<u64>,
    pub member: Vec<(u64, Option<u64>)>,
    pub folders: Vec<(u64, String, Option<u64>)>,
}

/// A row of the panel as it is listed: a folder's own row, or an object (by its place in the list).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Folder(u64),
    Object(usize),
}

/// An object out of the scene, held so undo (or the Objects panel's **Bring back**) can put it back where it was:
/// deleted, or come in and then undone.
pub struct Deleted {
    pub at: usize,
    pub object: Object,
    /// Deleted by hand (the panel offers it back), not taken out by an undo.
    pub deleted: bool,
}

/// How many objects out of the scene are held at once; the oldest goes for good past it (its undo marks are passed over).
pub const HELD_MAX: usize = 8;

pub struct Objects {
    pub list: Vec<Object>,
    pub active: usize,
    next_id: u64,
    /// Objects out of the scene that undo can bring back, the newest last.
    pub trash: Vec<Deleted>,
    /// The panel asked for this object to be renamed (its row shows a text box until it's done).
    pub renaming: Option<u64>,
    pub folders: Vec<Folder>,
    /// The objects picked in the panel with Ctrl and Shift clicks, for a merge, a mirror or a move into a folder (by number, in no order). Empty
    /// means the object in hand is the one meant.
    pub selected: Vec<u64>,
    /// The folder whose name is being typed.
    pub renaming_folder: Option<u64>,
    /// The order things were done in across the objects, for the one undo of the whole scene.
    pub journal: crate::journal::Journal,
}

impl Object {
    fn new(id: u64, name: String) -> Object {
        Object { id, name, visible: true, solo: false, locked: false, ghost: false, transform: Affine3A::IDENTITY, folder: None, parked: None }
    }
}

impl Objects {
    /// A scene of one object, which is the active one.
    pub fn new(name: &str) -> Objects {
        Objects { list: vec![Object::new(1, name.to_string())], active: 0, next_id: 2, trash: Vec::new(), renaming: None, folders: Vec::new(), selected: Vec::new(), renaming_folder: None, journal: Default::default() }
    }

    /// Back to one object (a new sphere or a file opened).
    pub fn reset(&mut self, name: &str) {
        let id = self.take_id();
        self.list = vec![Object::new(id, name.to_string())];
        self.active = 0;
        self.trash.clear();
        self.renaming = None;
        self.folders.clear();
        self.selected.clear();
        self.renaming_folder = None;
        self.journal.clear();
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
        self.trash.clear();
        self.renaming = None;
        self.folders.clear();
        self.selected.clear();
        self.renaming_folder = None;
        self.journal.clear();
    }

    /// Sets up the folders a file had: each object by its place in `from`'s list of folders (a place that isn't there is no folder).
    pub fn set_folders(&mut self, from: &[crate::io::FolderProps], member: &[(u64, Option<u32>)]) {
        self.folders.clear();
        let ids: Vec<u64> = from
            .iter()
            .map(|f| {
                let id = self.take_id();
                self.folders.push(Folder { id, name: f.name.clone(), open: f.open, visible: f.visible, solo: false, locked: f.locked, ghost: f.ghost, parent: None });
                id
            })
            .collect();
        // Each one's place inside another is a place in the same list (one that isn't there, or is itself, is no parent).
        for (k, f) in from.iter().enumerate() {
            self.folders[k].parent = f.parent.filter(|p| *p as usize != k).and_then(|p| ids.get(p as usize).copied());
        }
        for (id, place) in member {
            if let Some(o) = self.list.iter_mut().find(|o| o.id == *id) {
                o.folder = place.and_then(|p| ids.get(p as usize).copied());
            }
        }
        self.normalise();
    }

    /// The folders as a project keeps them, and each object's place among them.
    pub fn folder_props(&self) -> Vec<crate::io::FolderProps> {
        self.folders.iter().map(|f| crate::io::FolderProps { name: f.name.clone(), open: f.open, visible: f.visible, locked: f.locked, ghost: f.ghost, parent: f.parent.and_then(|p| self.folders.iter().position(|x| x.id == p)).map(|p| p as u32) }).collect()
    }

    pub fn folder_place(&self, i: usize) -> Option<u32> {
        let f = self.list[i].folder?;
        self.folders.iter().position(|x| x.id == f).map(|p| p as u32)
    }

    /// The folders this one sits inside, the nearest first (none for one at the top).
    pub fn ancestors(&self, folder: u64) -> Vec<u64> {
        let mut out = Vec::new();
        let mut at = self.folder(folder).and_then(|f| f.parent);
        while let Some(p) = at {
            // A loop in the parents (a damaged project) is cut where it comes round.
            if out.contains(&p) || p == folder {
                break;
            }
            out.push(p);
            at = self.folder(p).and_then(|f| f.parent);
        }
        out
    }

    /// The folders object `i` is inside: its own folder first, then the one that holds that.
    pub fn chain(&self, i: usize) -> Vec<u64> {
        match self.list[i].folder.filter(|f| self.folder(*f).is_some()) {
            Some(f) => std::iter::once(f).chain(self.ancestors(f)).collect(),
            None => Vec::new(),
        }
    }

    /// Whether `inner` is `outer` or sits somewhere inside it.
    pub fn within(&self, inner: u64, outer: u64) -> bool {
        inner == outer || self.ancestors(inner).contains(&outer)
    }

    /// How many folders deep a folder's own row is set (0 at the top).
    pub fn depth(&self, folder: u64) -> usize {
        self.ancestors(folder).len()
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

    /// Whether any folder object `i` is inside (or any folder in a folder) satisfies `test`.
    fn any_folder(&self, i: usize, test: impl Fn(&Folder) -> bool) -> bool {
        self.chain(i).into_iter().any(|f| self.folder(f).is_some_and(&test))
    }

    /// Object `i`'s own eye, and its folders'.
    pub fn is_on(&self, i: usize) -> bool {
        self.list[i].visible && !self.hidden_by_folder(i)
    }

    /// Whether a folder it is in, or one that holds that, has the eye shut.
    pub fn hidden_by_folder(&self, i: usize) -> bool {
        self.any_folder(i, |f| !f.visible)
    }

    /// Whether object `i` is soloed, by its own switch or its folders'.
    pub fn is_solo(&self, i: usize) -> bool {
        self.list[i].solo || self.solo_by_folder(i)
    }

    pub fn solo_by_folder(&self, i: usize) -> bool {
        self.any_folder(i, |f| f.solo)
    }

    /// Whether object `i` is locked, by its own switch or its folders'.
    pub fn is_locked(&self, i: usize) -> bool {
        self.list[i].locked || self.locked_by_folder(i)
    }

    pub fn locked_by_folder(&self, i: usize) -> bool {
        self.any_folder(i, |f| f.locked)
    }

    /// Whether object `i` is ghosted, by its own switch or its folders'.
    pub fn is_ghost(&self, i: usize) -> bool {
        self.list[i].ghost || self.ghost_by_folder(i)
    }

    pub fn ghost_by_folder(&self, i: usize) -> bool {
        self.any_folder(i, |f| f.ghost)
    }

    /// How object `i` is drawn.
    pub fn show(&self, i: usize) -> Show {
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
        } else if self.is_ghost(i) {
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
            Some(if self.ghost_by_folder(i) && !self.list[i].ghost && !self.any_solo() { "This object's folder is ghosted. Show the folder solid in the Objects panel to work on it." } else { "This object is ghosted. Show it solid in the Objects panel to work on it." })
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

    /// The panel's rows top to bottom: a folder's own row ahead of what is in it, and what is in it only while it and every folder around it is open.
    pub fn rows(&self) -> Vec<Row> {
        let mut out = Vec::with_capacity(self.list.len() + self.folders.len());
        let open = |f: &u64| self.folder(*f).is_some_and(|f| f.open);
        // The folders the last object was in, the outermost first: a row is made for each one the next object is in that the last wasn't.
        let mut last: Vec<u64> = Vec::new();
        for i in 0..self.list.len() {
            let mut chain = self.chain(i);
            chain.reverse();
            let same = chain.iter().zip(&last).take_while(|(a, b)| a == b).count();
            for k in same..chain.len() {
                if chain[..k].iter().all(open) {
                    out.push(Row::Folder(chain[k]));
                }
            }
            if chain.iter().all(open) {
                out.push(Row::Object(i));
            }
            last = chain;
        }
        out
    }

    /// The places in the list of the objects in this folder, and in the folders inside it.
    pub fn members(&self, folder: u64) -> Vec<usize> {
        (0..self.list.len()).filter(|&i| self.chain(i).contains(&folder)).collect()
    }

    /// Puts the list in order again after a change: a folder's objects together (the ones in folders inside it too), at the place of its first
    /// one, folders with nothing anywhere in them gone, and the active object still the active one. The picked objects that are gone are let go.
    pub fn normalise(&mut self) {
        let active = self.list.get(self.active).map(|o| o.id);
        let known: Vec<u64> = self.folders.iter().map(|f| f.id).collect();
        for o in &mut self.list {
            if o.folder.is_some_and(|f| !known.contains(&f)) {
                o.folder = None;
            }
        }
        // A folder inside one that isn't there, inside itself or round a loop is put at the top.
        let bad: Vec<u64> = self.folders.iter().filter(|f| f.parent.is_some_and(|p| p == f.id || !known.contains(&p) || self.ancestors(p).contains(&f.id))).map(|f| f.id).collect();
        for f in &mut self.folders {
            if bad.contains(&f.id) {
                f.parent = None;
            }
        }
        let chains: Vec<Vec<u64>> = (0..self.list.len()).map(|i| self.chain(i)).collect();
        let direct: Vec<Option<u64>> = self.list.iter().map(|o| o.folder).collect();
        let mut order: Vec<usize> = Vec::with_capacity(self.list.len());
        let mut seen: Vec<u64> = Vec::new();
        place(None, &self.folders, &chains, &direct, &mut order, &mut seen);
        let mut slots: Vec<Option<Object>> = std::mem::take(&mut self.list).into_iter().map(Some).collect();
        self.list = order.into_iter().filter_map(|k| slots[k].take()).collect();
        // The folders are listed as they stand in the panel (each ahead of what's in it), and one with nothing in it goes.
        let mut folders = std::mem::take(&mut self.folders);
        self.folders = seen.iter().filter_map(|id| folders.iter().position(|f| f.id == *id).map(|p| folders.remove(p))).collect();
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

    /// The objects these numbers name go into a new folder, which sits where the first of them did. A folder whose objects are all among them goes
    /// in whole, with what is inside it, and the new folder sits inside the folder they all shared if they shared one. `None` when none of them
    /// are in the list.
    pub fn group(&mut self, ids: &[u64], name: &str) -> Option<u64> {
        if !self.list.iter().any(|o| ids.contains(&o.id)) {
            return None;
        }
        let id = self.take_id();
        let name = self.unique_folder_name(name);
        let whole: Vec<u64> = self.folders.iter().map(|f| f.id).filter(|f| self.members(*f).iter().all(|&m| ids.contains(&self.list[m].id))).collect();
        let tops: Vec<u64> = whole.iter().copied().filter(|f| !self.ancestors(*f).iter().any(|a| whole.contains(a))).collect();
        let loose: Vec<usize> = (0..self.list.len()).filter(|&i| ids.contains(&self.list[i].id) && !self.chain(i).iter().any(|f| whole.contains(f))).collect();
        let mut homes: Vec<Option<u64>> = tops.iter().map(|f| self.folder(*f).and_then(|f| f.parent)).collect();
        homes.extend(loose.iter().map(|&i| self.chain(i).first().copied()));
        let home = homes.first().copied().flatten().filter(|h| homes.iter().all(|x| x == &Some(*h)));
        let mut made = Folder::new(id, name);
        made.parent = home;
        self.folders.push(made);
        for t in tops {
            if let Some(f) = self.folder_mut(t) {
                f.parent = Some(id);
            }
        }
        for i in loose {
            self.list[i].folder = Some(id);
        }
        self.normalise();
        Some(id)
    }

    /// The folder goes and what was in it stays where it is, one folder up.
    pub fn ungroup(&mut self, id: u64) {
        let up = self.folder(id).and_then(|f| f.parent);
        for o in &mut self.list {
            if o.folder == Some(id) {
                o.folder = up;
            }
        }
        for f in &mut self.folders {
            if f.parent == Some(id) {
                f.parent = up;
            }
        }
        self.folders.retain(|f| f.id != id);
        self.normalise();
    }

    /// Moves these objects (in the order they are in the list) to just before the object `before`, or to the end of the list, and puts them
    /// in `folder` (or out of every folder). With `carry` they are the objects of that folder, which moves with its own folders and goes inside
    /// `folder` as it is. Returns whether anything changed.
    pub fn relocate(&mut self, ids: &[u64], before: Option<u64>, folder: Option<u64>, carry: Option<u64>) -> bool {
        // A folder can't go inside itself or one of its own.
        if folder.is_some_and(|f| carry.is_some_and(|c| self.within(f, c))) {
            return false;
        }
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
        if carry.is_none() {
            for o in &mut moving {
                o.folder = folder;
            }
        }
        keep.splice(place..place, moving);
        self.list = keep;
        if let Some(f) = carry.and_then(|c| self.folder_mut(c)) {
            f.parent = folder;
        }
        self.active = active.and_then(|id| self.index_of(id)).unwrap_or(0);
        self.normalise();
        self.layout() != was
    }

    /// How things are arranged now.
    pub fn layout(&self) -> Layout {
        Layout { order: self.list.iter().map(|o| o.id).collect(), member: self.list.iter().map(|o| (o.id, o.folder)).collect(), folders: self.folders.iter().map(|f| (f.id, f.name.clone(), f.parent)).collect() }
    }

    /// Arranges things as they were (an undo or a redo of a step that moved them): objects that have come and gone since are left where they fit.
    pub fn restore(&mut self, to: &Layout) {
        self.folders.retain(|f| to.folders.iter().any(|(id, _, _)| *id == f.id));
        for (id, name, parent) in &to.folders {
            match self.folder_mut(*id) {
                // A folder still here keeps its name: a rename is its own undo (`sceneundo.rs`), not part of the move's.
                Some(f) => f.parent = *parent,
                None => {
                    let mut f = Folder::new(*id, name.clone());
                    f.parent = *parent;
                    self.folders.push(f);
                }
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

/// Lists the objects inside `parent` (or at the top) in the order the panel shows them: what is directly in it, objects and folders alike, by
/// where the first object of each stood in the list, each folder followed by what is inside it. Folders with no objects anywhere in them are skipped.
fn place(parent: Option<u64>, folders: &[Folder], chains: &[Vec<u64>], direct: &[Option<u64>], order: &mut Vec<usize>, seen: &mut Vec<u64>) {
    // (where it first stood, the folder if it is one, the object if not)
    let mut items: Vec<(usize, Option<u64>, usize)> = Vec::new();
    for (k, d) in direct.iter().enumerate() {
        if *d == parent || (parent.is_none() && chains[k].is_empty()) {
            items.push((k, None, k));
        }
    }
    for f in folders.iter().filter(|f| f.parent == parent) {
        if let Some(k) = chains.iter().position(|c| c.contains(&f.id)) {
            items.push((k, Some(f.id), k));
        }
    }
    items.sort_by_key(|i| i.0);
    for (_, folder, k) in items {
        match folder {
            None => order.push(k),
            Some(f) => {
                seen.push(f);
                place(Some(f), folders, chains, direct, order, seen);
            }
        }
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
        o.relocate(&[ids[0]], None, None, None);
        assert!(o.folder(f).is_some());
        o.relocate(&[ids[1]], None, None, None);
        assert!(o.folder(f).is_none() && o.list.iter().all(|x| x.folder.is_none()));
    }

    #[test]
    fn relocating_puts_objects_before_the_one_asked_for_and_in_its_folder() {
        let mut o = five();
        let ids: Vec<u64> = (3..5).map(|i| o.list[i].id).collect();
        let f = o.group(&ids, "Ears").unwrap();
        // Body out of the way, then the head dropped into the folder before the eye.
        let (head, eye) = (o.list[1].id, o.list[o.list.len() - 1].id);
        assert!(o.relocate(&[head], Some(eye), Some(f), None));
        assert_eq!(names(&o), ["Body", "Hat", "Ear", "Head", "Eye"]);
        assert_eq!(o.list[3].folder, Some(f));
        // Dropped at the end of the list and out of every folder.
        assert!(o.relocate(&[head], None, None, None));
        assert_eq!(names(&o), ["Body", "Hat", "Ear", "Eye", "Head"]);
        // Asking for the place it is in changes nothing.
        assert!(!o.relocate(&[head], None, None, None));
        // Before one of the moving ones means before the next that isn't.
        let (hat, ear) = (o.list[1].id, o.list[2].id);
        assert!(o.relocate(&[hat, ear], Some(hat), None, None));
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
        o.relocate(&ids, Some(eye), Some(f), None);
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
        // A rename since isn't taken back by putting the layout back: it is an undo of its own.
        let f = o.folders[0].id;
        o.rename_folder(f, "Head");
        o.restore(&after);
        assert_eq!(o.folders[0].name, "Head");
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

    /// Body, then Face (Head, Hat, and Ears with Ear in it), then Eye loose.
    fn nested() -> (Objects, u64, u64) {
        let mut o = five();
        let ids: Vec<u64> = (1..4).map(|i| o.list[i].id).collect();
        let face = o.group(&ids, "Face").unwrap();
        let ear = o.list[3].id;
        let ears = o.group(&[ear], "Ears").unwrap();
        (o, face, ears)
    }

    #[test]
    fn a_folder_made_from_objects_that_share_a_folder_sits_inside_it() {
        let (o, face, ears) = nested();
        assert_eq!(o.folder(ears).unwrap().parent, Some(face));
        assert_eq!(o.folder(face).unwrap().parent, None);
        assert_eq!(names(&o), ["Body", "Head", "Hat", "Ear", "Eye"]);
        assert_eq!(o.folders.iter().map(|f| f.id).collect::<Vec<_>>(), vec![face, ears], "each folder is listed ahead of what is in it");
        assert_eq!(o.rows(), vec![Row::Object(0), Row::Folder(face), Row::Object(1), Row::Object(2), Row::Folder(ears), Row::Object(3), Row::Object(4)]);
        assert_eq!((o.depth(face), o.depth(ears), o.chain(3)), (0, 1, vec![ears, face]));
        assert_eq!(o.members(face), vec![1, 2, 3], "a folder's objects count the ones in folders inside it");
        assert_eq!(o.members(ears), vec![3]);
    }

    #[test]
    fn closing_a_folder_closes_the_folders_inside_it_and_closing_an_inner_one_leaves_the_rest() {
        let (mut o, face, ears) = nested();
        o.folder_mut(ears).unwrap().open = false;
        assert_eq!(o.rows(), vec![Row::Object(0), Row::Folder(face), Row::Object(1), Row::Object(2), Row::Folder(ears), Row::Object(4)]);
        o.folder_mut(ears).unwrap().open = true;
        o.folder_mut(face).unwrap().open = false;
        assert_eq!(o.rows(), vec![Row::Object(0), Row::Folder(face), Row::Object(4)], "the inner folder's row goes with what's in it");
    }

    #[test]
    fn a_folders_eye_solo_lock_and_ghost_reach_every_folder_inside_it() {
        let (mut o, face, ears) = nested();
        o.folder_mut(face).unwrap().visible = false;
        assert_eq!([o.show(0), o.show(1), o.show(3), o.show(4)], [Show::Solid, Show::Hidden, Show::Hidden, Show::Solid]);
        assert!(o.hidden_by_folder(3) && !o.is_on(3));
        o.folder_mut(face).unwrap().visible = true;
        o.folder_mut(face).unwrap().ghost = true;
        assert_eq!([o.show(0), o.show(1), o.show(3), o.show(4)], [Show::Solid, Show::Ghost, Show::Ghost, Show::Solid]);
        assert!(o.why_object_not(3).unwrap().contains("folder is ghosted"));
        o.folder_mut(face).unwrap().ghost = false;
        o.folder_mut(ears).unwrap().locked = true;
        assert_eq!([o.is_locked(1), o.is_locked(3)], [false, true], "an inner folder's lock reaches only what is in it");
        assert!(o.why_object_not(3).unwrap().contains("folder is locked"));
        o.folder_mut(ears).unwrap().locked = false;
        o.folder_mut(face).unwrap().solo = true;
        assert_eq!([o.show(0), o.show(1), o.show(3), o.show(4)], [Show::Ghost, Show::Solid, Show::Solid, Show::Ghost]);
        assert!(o.exported(3) && !o.exported(0));
    }

    #[test]
    fn a_folder_moves_with_the_folders_inside_it_and_never_goes_inside_itself() {
        let (mut o, face, ears) = nested();
        let ids: Vec<u64> = o.members(face).iter().map(|&m| o.list[m].id).collect();
        let body = o.list[0].id;
        assert!(o.relocate(&ids, Some(body), None, Some(face)));
        assert_eq!(names(&o), ["Head", "Hat", "Ear", "Body", "Eye"]);
        assert_eq!(o.folder(ears).unwrap().parent, Some(face), "what was inside it stays inside it");
        // Into the folder inside it: refused, and nothing moves.
        assert!(!o.relocate(&ids, None, Some(ears), Some(face)));
        assert_eq!(o.folder(face).unwrap().parent, None);
        // Into a folder of its own: it nests.
        let eye = o.list[4].id;
        let other = o.group(&[eye], "Eyes").unwrap();
        assert!(o.relocate(&ids, None, Some(other), Some(face)));
        assert_eq!(o.folder(face).unwrap().parent, Some(other));
        assert_eq!(o.folder(ears).unwrap().parent, Some(face));
        assert_eq!(o.chain(o.index_of(ids[2]).unwrap()), vec![ears, face, other]);
        assert_eq!(o.depth(ears), 2);
    }

    #[test]
    fn taking_a_folder_apart_lifts_what_is_in_it_one_folder_up() {
        let (mut o, face, ears) = nested();
        o.ungroup(face);
        assert_eq!(o.folder(ears).unwrap().parent, None);
        assert_eq!((o.list[1].folder, o.list[3].folder), (None, Some(ears)));
        let (mut o, face, ears) = nested();
        o.ungroup(ears);
        assert_eq!(o.list[3].folder, Some(face));
        assert!(o.folder(ears).is_none());
    }

    #[test]
    fn grouping_a_whole_folder_wraps_it_instead_of_flattening_it() {
        let (mut o, face, ears) = nested();
        let ids: Vec<u64> = o.members(face).iter().map(|&m| o.list[m].id).collect();
        let outer = o.group(&ids, "Head").unwrap();
        assert_eq!((o.folder(face).unwrap().parent, o.folder(ears).unwrap().parent), (Some(outer), Some(face)));
        assert_eq!(o.folders.iter().map(|f| f.id).collect::<Vec<_>>(), vec![outer, face, ears]);
        // Part of a folder and something outside it: the new folder is at the top and the objects leave where they were.
        let (mut o, face, _) = nested();
        let ids = vec![o.list[1].id, o.list[4].id];
        let mixed = o.group(&ids, "Mix").unwrap();
        assert_eq!(o.folder(mixed).unwrap().parent, None);
        assert_eq!(o.members(face).len(), 2);
    }

    #[test]
    fn the_arrangement_comes_back_through_an_undo_with_the_nesting() {
        let (mut o, face, ears) = nested();
        let before = o.layout();
        o.ungroup(face);
        o.relocate(&[o.list[3].id], None, None, None);
        assert_ne!(o.layout(), before);
        o.restore(&before);
        assert_eq!(o.layout(), before);
        assert_eq!(o.folder(ears).unwrap().parent, Some(face));
    }

    #[test]
    fn a_project_keeps_the_nesting_and_the_ghost_and_a_damaged_one_is_put_right() {
        let (mut o, face, ears) = nested();
        o.folder_mut(ears).unwrap().ghost = true;
        let props = o.folder_props();
        assert_eq!(props.iter().map(|f| f.parent).collect::<Vec<_>>(), vec![None, Some(0)]);
        let places: Vec<(u64, Option<u32>)> = (0..o.len()).map(|i| (o.list[i].id, o.folder_place(i))).collect();
        let mut back = five();
        let same: Vec<(u64, Option<u32>)> = back.list.iter().map(|x| x.id).zip(places.iter().map(|p| p.1)).collect();
        back.set_folders(&props, &same);
        assert_eq!(back.folders.len(), 2);
        let (f, e) = (back.folders[0].id, back.folders[1].id);
        assert_eq!((back.folders[1].parent, back.folders[1].ghost, back.folders[0].ghost), (Some(f), true, false));
        assert_eq!(back.chain(3), vec![e, f]);
        // Two folders each saying the other holds it, and one saying it holds itself, come back flat.
        let mut bad = props.clone();
        bad[0].parent = Some(1);
        let mut odd = five();
        odd.set_folders(&bad, &same);
        assert!(odd.folders.iter().any(|f| f.parent.is_none()), "a loop is cut");
        assert_eq!(odd.members(odd.folders[0].id).len() + odd.members(odd.folders[1].id).len() > 0, true);
        bad[0].parent = Some(0);
        bad[1].parent = Some(1);
        let mut selfish = five();
        selfish.set_folders(&bad, &same);
        assert!(selfish.folders.iter().all(|f| f.parent.is_none()));
        let _ = face;
    }
}
