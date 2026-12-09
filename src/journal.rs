//! One undo for the whole scene. Each object keeps its own history (`history.rs`), and its History panel walks that
//! alone; this is the order things were done in across them, so Undo and Redo go back and forth through the scene as
//! it was worked: a stroke on one object, picking another, a stroke there, picking a few in the panel, and so on.
//!
//! It holds no steps, only marks: "object 3 made step 812", "the pick went from this to that", "objects 7 and 8 came
//! in" and "object 5 was deleted". The window looks once a frame for a step newer than any it has seen and for a change
//! of pick (`watch`), so no tool has to tell it; what adds or deletes an object says so (`note`). A press of Undo takes
//! the newest mark and carries it out (`App::journal_press`). A mark whose step has gone (let go for the budget, or
//! walked past in the History panel) or whose object has gone for good is passed over.

use std::collections::VecDeque;

/// Which object is in hand and which are picked in the panel.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Pick {
    pub active: u64,
    pub selected: Vec<u64>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Mark {
    /// Object `object` kept step `step` in its own history.
    Step { object: u64, step: u64 },
    /// The pick changed from one to the other.
    Pick { from: Pick, to: Pick },
    /// These objects came into the scene (made, opened, copied, brought back), with the pick as it was before. Undo
    /// takes them out and holds them; redo puts them back.
    Added { objects: Vec<u64>, before: Pick },
    /// This object was deleted, with the pick as it was before. Undo puts it back; redo deletes it again.
    Removed { object: u64, before: Pick },
    /// Objects' or folders' eye, solo, lock, ghost or name changed: each as it was and as it became.
    Looks { changes: Vec<(Key, Look, Look)> },
    /// Something the window keeps beside the objects changed (the pinboard's pictures, where the parts stand on the plate). The window holds
    /// the other side under `key`, and undo and redo swap the two, so one copy serves both ways.
    Swap { what: Swap, key: u64 },
}

/// An object or a folder, by its number.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Object(u64),
    Folder(u64),
}

/// What the Objects panel shows of an object or a folder and lets you change with a click or a rename.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Look {
    pub name: String,
    pub visible: bool,
    pub solo: bool,
    pub locked: bool,
    pub ghost: bool,
}

/// What a [`Mark::Swap`] swaps.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Swap {
    Pictures,
    Plate,
}

/// Presses beyond this are ignored, as the histories ignore theirs.
const PRESS_MAX: usize = 64;

#[derive(Default)]
pub struct Journal {
    back: Vec<Mark>,
    ahead: Vec<Mark>,
    /// The pick as it was last looked at.
    seen: Option<Pick>,
    /// The newest step number looked at. Step numbers are never reused in a session, so a newer one is a new step.
    top: u64,
    /// Undo (false) and redo (true) pressed and not yet carried out.
    presses: VecDeque<bool>,
    /// An object that came in or was put back and will be taken in hand once the card has it.
    expect: Option<u64>,
    /// The keys of swaps that can't be carried out any more (new work ended what could be redone), for the window to let go of.
    gone: Vec<u64>,
    /// The last swap key given out.
    next_key: u64,
    /// How many times it has been cleared (a new or opened scene), so what the window watches knows to start afresh.
    pub epoch: u64,
}

impl Journal {
    /// A new or opened scene: nothing to go back to. (The step numbers carry on, so `top` stays.)
    pub fn clear(&mut self) {
        self.back.clear();
        self.ahead.clear();
        self.seen = None;
        self.presses.clear();
        self.expect = None;
        self.gone.clear();
        self.epoch += 1;
    }

    /// New work: what could be redone goes, and the window is told which of its swaps went with it.
    fn new_work(&mut self) {
        for m in self.ahead.drain(..) {
            if let Mark::Swap { key, .. } = m {
                self.gone.push(key);
            }
        }
    }

    /// Swap keys the window can let go of.
    pub fn take_gone(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.gone)
    }

    /// A key for a new [`Mark::Swap`].
    pub fn swap_key(&mut self) -> u64 {
        self.next_key += 1;
        self.next_key
    }

    /// Whether there is nothing to undo or redo (so whatever the window keeps for swaps can go).
    pub fn is_empty(&self) -> bool {
        self.back.is_empty() && self.ahead.is_empty()
    }

    /// Notes what changed since the last look: a new step on the object in hand (`newest` is its history's newest step
    /// done), then a new pick. Either is new work, so what could be redone goes.
    pub fn watch(&mut self, object: u64, newest: Option<u64>, pick: Pick) {
        if let Some(step) = newest
            && step > self.top
        {
            self.top = step;
            self.back.push(Mark::Step { object, step });
            self.new_work();
        }
        match &self.seen {
            Some(old) if *old == pick => {}
            // An object that came in (or was put back) is taken in hand once the card has it: part of that, not a pick.
            Some(_) if self.expect == Some(pick.active) => {
                self.seen = Some(pick);
                self.expect = None;
            }
            Some(old) => {
                self.back.push(Mark::Pick { from: old.clone(), to: pick.clone() });
                self.new_work();
                self.seen = Some(pick);
            }
            None => self.seen = Some(pick),
        }
    }

    /// Objects came in or went, which is new work: what could be redone goes. `pick` is the pick now, so the change of
    /// pick that came with it isn't taken for one of its own.
    pub fn note(&mut self, mark: Mark, pick: Pick) {
        self.back.push(mark);
        self.new_work();
        self.seen = Some(pick);
    }

    /// Object `id` will be taken in hand on its own once the card has it (it came in, or was put back): when it is, that
    /// isn't a pick of its own.
    pub fn expect(&mut self, id: Option<u64>) {
        self.expect = id;
    }

    /// The pick is now this because the journal put it there, so it isn't new work.
    pub fn saw(&mut self, pick: Pick) {
        self.seen = Some(pick);
    }

    pub fn press(&mut self, redo: bool) {
        if self.presses.len() < PRESS_MAX {
            self.presses.push_back(redo);
        }
    }

    /// The oldest press waiting, left in place until [`done_press`](Self::done_press).
    pub fn pressed(&self) -> Option<bool> {
        self.presses.front().copied()
    }

    pub fn done_press(&mut self) {
        self.presses.pop_front();
    }

    /// The mark an undo (or a redo) would carry out next, taken off its list. Give it to [`went`](Self::went) once carried
    /// out, to [`keep`](Self::keep) if it has to wait, or drop it if it can't be carried out at all.
    pub fn take(&mut self, redo: bool) -> Option<Mark> {
        if redo { self.ahead.pop() } else { self.back.pop() }
    }

    /// The mark an undo (or a redo) would carry out next, left in place.
    pub fn next(&self, redo: bool) -> Option<&Mark> {
        if redo { self.ahead.last() } else { self.back.last() }
    }

    /// The mark was carried out: it can be carried back the other way.
    pub fn went(&mut self, redo: bool, mark: Mark) {
        if redo { self.back.push(mark) } else { self.ahead.push(mark) }
    }

    /// The mark couldn't be carried out yet: it goes back where it was.
    pub fn keep(&mut self, redo: bool, mark: Mark) {
        if redo { self.ahead.push(mark) } else { self.back.push(mark) }
    }

    pub fn can(&self, redo: bool) -> bool {
        if redo { !self.ahead.is_empty() } else { !self.back.is_empty() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(active: u64) -> Pick {
        Pick { active, selected: Vec::new() }
    }

    #[test]
    fn steps_and_picks_go_back_in_the_order_they_were_made() {
        let mut j = Journal::default();
        j.watch(1, None, pick(1));
        j.watch(1, Some(10), pick(1));
        j.watch(1, Some(10), pick(2));
        j.watch(2, Some(11), pick(2));
        // Looking again with nothing new adds nothing, and an older step (one undone) isn't new.
        j.watch(2, Some(11), pick(2));
        j.watch(2, Some(5), pick(2));
        assert_eq!(j.take(false), Some(Mark::Step { object: 2, step: 11 }));
        assert_eq!(j.take(false), Some(Mark::Pick { from: pick(1), to: pick(2) }));
        assert_eq!(j.take(false), Some(Mark::Step { object: 1, step: 10 }));
        assert_eq!(j.take(false), None);
    }

    #[test]
    fn a_mark_carried_out_can_be_carried_back_and_new_work_drops_the_redo() {
        let mut j = Journal::default();
        j.watch(1, Some(10), pick(1));
        j.watch(1, Some(10), pick(2));
        let m = j.take(false).unwrap();
        j.went(false, m.clone());
        // Putting the pick back is the journal's own doing, not a new pick.
        j.saw(pick(1));
        j.watch(1, Some(10), pick(1));
        assert!(j.can(true));
        assert_eq!(j.take(true), Some(m.clone()));
        j.keep(true, m);
        // A new pick is new work.
        j.watch(1, Some(10), pick(3));
        assert!(!j.can(true));
    }

    #[test]
    fn an_object_coming_in_is_one_mark_and_taking_it_in_hand_is_not_another() {
        let mut j = Journal::default();
        j.watch(1, None, pick(1));
        j.note(Mark::Added { objects: vec![2], before: pick(1) }, pick(1));
        j.expect(Some(2));
        // The card has it a few frames on and it is taken in hand: no pick mark of its own.
        j.watch(1, None, pick(1));
        j.watch(2, None, pick(2));
        assert_eq!(j.take(false), Some(Mark::Added { objects: vec![2], before: pick(1) }));
        assert_eq!(j.take(false), None);
        // Deleting is new work too: the redo goes.
        j.went(false, Mark::Added { objects: vec![2], before: pick(1) });
        j.note(Mark::Removed { object: 1, before: pick(1) }, pick(3));
        assert!(!j.can(true));
        j.watch(3, None, pick(3));
        assert_eq!(j.take(false), Some(Mark::Removed { object: 1, before: pick(1) }));
    }

    #[test]
    fn a_swap_that_can_not_be_redone_any_more_is_handed_back_to_let_go_of() {
        let mut j = Journal::default();
        j.watch(1, None, pick(1));
        let key = j.swap_key();
        j.note(Mark::Swap { what: Swap::Pictures, key }, pick(1));
        let m = j.take(false).unwrap();
        j.went(false, m);
        assert!(j.take_gone().is_empty());
        // New work ends the redo, and the swap's other side can go.
        j.watch(1, Some(4), pick(1));
        assert_eq!(j.take_gone(), vec![key]);
        assert_ne!(j.swap_key(), key);
    }

    #[test]
    fn presses_wait_in_order_and_a_cleared_journal_forgets_them() {
        let mut j = Journal::default();
        j.watch(1, Some(5), pick(1));
        j.press(false);
        j.press(true);
        assert_eq!(j.pressed(), Some(false));
        j.done_press();
        assert_eq!(j.pressed(), Some(true));
        j.clear();
        assert_eq!(j.pressed(), None);
        // Step numbers carry on past a clear, so an old one isn't taken for new.
        j.watch(1, Some(3), pick(1));
        assert!(!j.can(false));
    }
}
