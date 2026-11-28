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
    /// `None` for the active object.
    pub parked: Option<Slot>,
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
}

impl Object {
    fn new(id: u64, name: String) -> Object {
        Object { id, name, visible: true, solo: false, locked: false, ghost: false, transform: Affine3A::IDENTITY, parked: None }
    }
}

impl Objects {
    /// A scene of one object, which is the active one.
    pub fn new(name: &str) -> Objects {
        Objects { list: vec![Object::new(1, name.to_string())], active: 0, next_id: 2, trash: None, renaming: None }
    }

    /// Back to one object (a new sphere or a file opened).
    pub fn reset(&mut self, name: &str) {
        let id = self.take_id();
        self.list = vec![Object::new(id, name.to_string())];
        self.active = 0;
        self.trash = None;
        self.renaming = None;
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
        self.list.iter().any(|o| o.solo)
    }

    /// How object `i` is drawn.
    pub fn show(&self, i: usize) -> Show {
        let o = &self.list[i];
        if self.any_solo() {
            if o.solo {
                Show::Solid
            } else if o.visible {
                Show::Ghost
            } else {
                Show::Hidden
            }
        } else if !o.visible {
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
        if self.any_solo() { self.list[i].solo } else { self.list[i].visible }
    }

    /// Why the active object can't be changed, if it can't.
    pub fn why_not(&self) -> Option<&'static str> {
        let o = self.current();
        if o.locked {
            Some("This object is locked. Unlock it in the Objects panel to work on it.")
        } else if self.show(self.active) == Show::Ghost {
            Some("This object is ghosted. Show it solid in the Objects panel to work on it.")
        } else if self.show(self.active) == Show::Hidden {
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
        at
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
}
