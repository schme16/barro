//! The scene's undo for what isn't a step on any object's history. The journal (`journal.rs`) keeps the order; this is the window's side.
//!
//! The Objects panel's eyes, solos, locks, ghosts and names, and the pinboard's pictures, are watched once a frame, as the pick is: when
//! nothing is held (no button down, no box being typed in) and they differ from how they were last seen, that's one mark. So a click on an
//! eye, a rename, a picture dragged across its plane or a slider let go is one undo, and no tool has to say so. Laying the parts on the plate
//! and putting them back say so themselves (`printplate.rs`), as they move many objects at once.

use std::collections::HashMap;

use super::BarroApp;
use super::printplate::PlateSide;
use crate::journal::{Key, Look, Mark, Swap};
use crate::objects::Objects;
use crate::refpics::Picture;

/// The other side of a [`Mark::Swap`].
pub(super) enum Side {
    Pictures(Vec<Picture>),
    Plate(PlateSide),
}

#[derive(Default)]
pub struct SceneUndo {
    /// How the panel's rows and the pictures were last seen (`None` until the first look after a new or opened scene).
    looks: Option<Vec<(Key, Look)>>,
    pictures: Option<Vec<Picture>>,
    /// The journal's clears seen, so a new or opened scene isn't taken for a change.
    epoch: u64,
    sides: HashMap<u64, Side>,
}

fn look_of(name: &str, visible: bool, solo: bool, locked: bool, ghost: bool) -> Look {
    Look { name: name.to_string(), visible, solo, locked, ghost }
}

fn looks_of(objs: &Objects) -> Vec<(Key, Look)> {
    let objects = objs.list.iter().map(|o| (Key::Object(o.id), look_of(&o.name, o.visible, o.solo, o.locked, o.ghost)));
    let folders = objs.folders.iter().map(|f| (Key::Folder(f.id), look_of(&f.name, f.visible, f.solo, f.locked, f.ghost)));
    objects.chain(folders).collect()
}

/// Whether the panel is as `seen` has it, without making anything (it is asked every frame).
fn looks_same(objs: &Objects, seen: &[(Key, Look)]) -> bool {
    let same = |l: &Look, name: &str, visible: bool, solo: bool, locked: bool, ghost: bool| l.name == name && l.visible == visible && l.solo == solo && l.locked == locked && l.ghost == ghost;
    seen.len() == objs.list.len() + objs.folders.len()
        && objs.list.iter().zip(seen).all(|(o, (k, l))| *k == Key::Object(o.id) && same(l, &o.name, o.visible, o.solo, o.locked, o.ghost))
        && objs.folders.iter().zip(&seen[objs.list.len()..]).all(|(f, (k, l))| *k == Key::Folder(f.id) && same(l, &f.name, f.visible, f.solo, f.locked, f.ghost))
}

/// What changed between two looks, for the rows in both (one that came or went isn't a change of its look).
pub(super) fn looks_diff(was: &[(Key, Look)], now: &[(Key, Look)]) -> Vec<(Key, Look, Look)> {
    now.iter().filter_map(|(k, l)| was.iter().find(|(w, _)| w == k).filter(|(_, o)| o != l).map(|(_, o)| (*k, o.clone(), l.clone()))).collect()
}

/// Puts each row's look as `want` picks it (as it was, or as it became), where the row is still there.
pub(super) fn put_looks(objs: &mut Objects, changes: &[(Key, Look, Look)], redo: bool) {
    for (k, was, became) in changes {
        let l = if redo { became } else { was };
        match *k {
            Key::Object(id) => {
                if let Some(i) = objs.index_of(id) {
                    let o = &mut objs.list[i];
                    (o.name, o.visible, o.solo, o.locked, o.ghost) = (l.name.clone(), l.visible, l.solo, l.locked, l.ghost);
                }
            }
            Key::Folder(id) => {
                if let Some(f) = objs.folder_mut(id) {
                    (f.name, f.visible, f.solo, f.locked, f.ghost) = (l.name.clone(), l.visible, l.solo, l.locked, l.ghost);
                }
            }
        }
    }
}

impl BarroApp {
    /// Once a frame, beside the journal's own look: notes a change to the panel's rows or to the pictures as one mark, once nothing is held.
    pub(super) fn scene_watch(&mut self, ctx: &egui::Context) {
        let su = &mut self.scene_undo;
        for k in self.objs.journal.take_gone() {
            su.sides.remove(&k);
        }
        if su.epoch != self.objs.journal.epoch {
            su.epoch = self.objs.journal.epoch;
            su.looks = None;
            su.pictures = None;
            su.sides.clear();
        }
        let settled = ctx.input(|i| !i.pointer.any_down()) && ctx.memory(|m| m.focused().is_none());
        if !settled {
            return;
        }
        if !su.looks.as_ref().is_some_and(|s| looks_same(&self.objs, s)) {
            let now = looks_of(&self.objs);
            let changes = su.looks.as_ref().map(|was| looks_diff(was, &now)).unwrap_or_default();
            su.looks = Some(now);
            if !changes.is_empty() {
                self.objs.journal.note(Mark::Looks { changes }, self.pick_now());
            }
        }
        let su = &mut self.scene_undo;
        let list = &self.refs.book.list;
        if !su.pictures.as_ref().is_some_and(|s| s.len() == list.len() && s.iter().zip(list).all(|(a, b)| a.same(b))) {
            if let Some(was) = su.pictures.replace(list.clone()) {
                let key = self.objs.journal.swap_key();
                su.sides.insert(key, Side::Pictures(was));
                self.objs.journal.note(Mark::Swap { what: Swap::Pictures, key }, self.pick_now());
            }
        }
    }

    /// Notes a change the window made itself, with what it was before, as one mark.
    pub(super) fn scene_note(&mut self, side: Side) {
        let what = match side {
            Side::Pictures(_) => Swap::Pictures,
            Side::Plate(_) => Swap::Plate,
        };
        let key = self.objs.journal.swap_key();
        self.scene_undo.sides.insert(key, side);
        self.objs.journal.note(Mark::Swap { what, key }, self.pick_now());
    }

    /// Carries out a mark of the panel's rows, and sees the result so it isn't taken for new work.
    pub(super) fn scene_looks(&mut self, changes: &[(Key, Look, Look)], redo: bool) {
        put_looks(&mut self.objs, changes, redo);
        self.scene_undo.looks = Some(looks_of(&self.objs));
        self.drawn = None;
        self.files.changed();
    }

    /// Carries out a swap: what the window has goes under the key and what was there comes back. False when it was let go.
    pub(super) fn scene_swap(&mut self, key: u64) -> bool {
        let Some(mut side) = self.scene_undo.sides.remove(&key) else { return false };
        match &mut side {
            Side::Pictures(list) => {
                std::mem::swap(list, &mut self.refs.book.list);
                self.scene_undo.pictures = Some(self.refs.book.list.clone());
                if self.refs.moving.is_some_and(|id| self.refs.book.get(id).is_none()) {
                    self.refs.moving = None;
                }
            }
            Side::Plate(plate) => self.plate_swap(plate),
        }
        self.scene_undo.sides.insert(key, side);
        self.drawn = None;
        self.files.changed();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_of_look_goes_back_and_forward_and_a_row_that_came_or_went_is_not_one() {
        let mut o = Objects::new("Sphere");
        let was = looks_of(&o);
        o.list[0].visible = false;
        o.rename(0, "Head");
        let now = looks_of(&o);
        assert!(looks_same(&o, &now) && !looks_same(&o, &was));
        let changes = looks_diff(&was, &now);
        assert_eq!(changes.len(), 1);
        put_looks(&mut o, &changes, false);
        assert!(o.list[0].visible && o.list[0].name == "Sphere");
        put_looks(&mut o, &changes, true);
        assert!(!o.list[0].visible && o.list[0].name == "Head");
        // A folder that wasn't there before has nothing to go back to.
        let f = o.group(&[o.list[0].id], "Face").unwrap();
        assert!(looks_diff(&now, &looks_of(&o)).is_empty());
        let grouped = looks_of(&o);
        o.rename_folder(f, "Skull");
        assert_eq!(looks_diff(&grouped, &looks_of(&o)), vec![(Key::Folder(f), look_of("Face", true, false, false, false), look_of("Skull", true, false, false, false))]);
    }
}
