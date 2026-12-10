//! One undo for the whole scene. Each object keeps its own history (`history.rs`), and its History panel walks that
//! alone; this is the order things were done in across them, so Undo and Redo go back and forth through the scene as
//! it was worked: a stroke on one object, picking another, a stroke there, picking a few in the panel, and so on.
//!
//! It holds no steps, only marks: "object 3 made step 812", "the pick went from this to that", "objects 7 and 8 came
//! in" and "object 5 was deleted". The window looks once a frame for a step newer than any it has seen and for a change
//! of pick (`watch`), so no tool has to tell it; what adds or deletes an object says so (`note`). A press of Undo takes
//! the newest mark and carries it out (`App::journal_press`). A mark whose step has gone (let go for the budget, or
//! walked past in the History panel) or whose object has gone for good is passed over.
//!
//! It is the whole of the work in hand, not only the clay. The tool and brush settings (`working.rs`) and the points of the Tube, Lathe
//! and Trace curves are watched the same way, each change a mark of what it was and what it became, and noted only once nothing is being
//! dragged, so a slider held down or a point dragged round is one step. Every mark keeps the view it was made in: the camera is never a
//! step itself, but carrying a mark out, either way, swings the view back to where it was then.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::app::curve::Kind;
use crate::camera::Pose;
use crate::curvetool::{Edit, State as CurveState};
use crate::working::Working;

/// Which object is in hand and which are picked in the panel.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Pick {
    pub active: u64,
    pub selected: Vec<u64>,
}

#[derive(Clone, PartialEq, Debug)]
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
    /// A tool or brush setting, a toggle, the layer or face set in hand or a choice in the curve panel changed: all of them as they were and as they became.
    Settings { before: Box<Working>, after: Box<Working> },
    /// The points or the look of the curve a Tube, Lathe or Trace holds for object `owner` changed. (The states are shared with the marks beside them.)
    Curve { kind: Kind, owner: u64, before: Arc<CurveState>, after: Arc<CurveState> },
}

/// A mark and the view it was made in.
#[derive(Clone, Debug)]
struct Entry {
    mark: Mark,
    view: Option<Pose>,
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
    back: Vec<Entry>,
    ahead: Vec<Entry>,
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
    /// The camera as it is now, given once a frame, for the marks made in it.
    view: Option<Pose>,
    /// The view of the mark last taken, and the view of the last one carried out (for the window to swing to).
    taken: Option<Pose>,
    carried: Option<Pose>,
    /// The settings as they were last looked at.
    settings: Option<Working>,
    /// Each curve as it was last looked at, and whose it was.
    curves: [Option<(u64, Arc<CurveState>)>; 3],
}

/// Which of the three curves.
fn slot(kind: Kind) -> usize {
    match kind {
        Kind::Tube => 0,
        Kind::Lathe => 1,
        Kind::Trace => 2,
    }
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
        self.settings = None;
        self.curves = [None, None, None];
        self.carried = None;
        self.epoch += 1;
    }

    /// The camera as it is this frame: what the marks made now will bring the view back to.
    pub fn set_view(&mut self, view: Pose) {
        self.view = Some(view);
    }

    /// The view of the mark carried out last, once (the window swings the camera to it).
    pub fn take_carried(&mut self) -> Option<Pose> {
        self.carried.take()
    }

    /// Puts a mark on the end, with the view it is made in.
    fn push(&mut self, mark: Mark) {
        self.back.push(Entry { mark, view: self.view });
    }

    /// Looks at the work in hand: a change of settings is one mark, noted once `calm` (nothing held down, nothing being dragged), so
    /// a slider held for a second is a single step from where it began to where it ended. New work, so what could be redone goes.
    pub fn watch_settings(&mut self, now: &Working, calm: bool) {
        let Some(seen) = &mut self.settings else {
            self.settings = Some(now.clone());
            return;
        };
        // Another object has its own layer: coming to it is the pick's change, not this one's.
        if seen.object != now.object {
            seen.object = now.object;
            seen.layer = now.layer;
        }
        if *seen == *now || !calm {
            return;
        }
        let before = Box::new(std::mem::replace(seen, now.clone()));
        self.push(Mark::Settings { before, after: Box::new(now.clone()) });
        self.new_work();
    }

    /// The settings as they were last looked at, for the next copy to share what hasn't changed.
    pub fn working_seen(&self) -> Option<&Working> {
        self.settings.as_ref()
    }

    /// The settings are this now because the window put them there (an undo, a redo, **Make it clay** putting the tool away): not a change.
    pub fn saw_settings(&mut self, now: Working) {
        self.settings = Some(now);
    }

    /// Looks at the points of one curve, the same way. `owner` is the object they were drawn for; another owner's curve is a new one.
    pub fn watch_curve(&mut self, kind: Kind, owner: u64, edit: &Edit, calm: bool) {
        let seen = &mut self.curves[slot(kind)];
        let before = match seen {
            Some((was, before)) if *was == owner => before.clone(),
            _ => {
                *seen = Some((owner, Arc::new(edit.state())));
                return;
            }
        };
        if !calm || edit.dragging() || !before.differs(edit) {
            return;
        }
        let after = Arc::new(edit.state());
        *seen = Some((owner, after.clone()));
        self.push(Mark::Curve { kind, owner, before, after });
        self.new_work();
    }

    /// The curve is whatever it is now (**Make it clay** took it, an undo put it back): the next look takes it as it finds it.
    pub fn forget_curve(&mut self, kind: Kind) {
        self.curves[slot(kind)] = None;
    }

    /// New work: what could be redone goes, and the window is told which of its swaps went with it.
    fn new_work(&mut self) {
        for e in self.ahead.drain(..) {
            if let Mark::Swap { key, .. } = e.mark {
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
            self.push(Mark::Step { object, step });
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
                let mark = Mark::Pick { from: old.clone(), to: pick.clone() };
                self.push(mark);
                self.new_work();
                self.seen = Some(pick);
            }
            None => self.seen = Some(pick),
        }
    }

    /// Objects came in or went, which is new work: what could be redone goes. `pick` is the pick now, so the change of
    /// pick that came with it isn't taken for one of its own.
    pub fn note(&mut self, mark: Mark, pick: Pick) {
        self.push(mark);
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
        let e = if redo { self.ahead.pop() } else { self.back.pop() }?;
        self.taken = e.view;
        Some(e.mark)
    }

    /// The mark an undo (or a redo) would carry out next, left in place.
    pub fn next(&self, redo: bool) -> Option<&Mark> {
        if redo { self.ahead.last() } else { self.back.last() }.map(|e| &e.mark)
    }

    /// The mark was carried out: it can be carried back the other way, in the view it was made in, which the window swings to.
    pub fn went(&mut self, redo: bool, mark: Mark) {
        let e = Entry { mark, view: self.taken };
        self.carried = e.view;
        if redo { self.back.push(e) } else { self.ahead.push(e) }
    }

    /// The mark couldn't be carried out yet: it goes back where it was.
    pub fn keep(&mut self, redo: bool, mark: Mark) {
        let e = Entry { mark, view: self.taken };
        if redo { self.ahead.push(e) } else { self.back.push(e) }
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

    fn radius(r: f32) -> Working {
        Working { radius: r, ..Working::default() }
    }

    fn view(distance: f32) -> Pose {
        Pose { target: glam::Vec3::ZERO, distance, rot: glam::Quat::IDENTITY, fov_y: 0.6, ortho: false }
    }

    fn curve_of(n: usize) -> Edit {
        let mut e = Edit::default();
        e.pts = (0..n).map(|i| crate::curve::CurvePt::at(glam::Vec3::new(i as f32, 0.0, 0.0), 0.1)).collect();
        e
    }

    #[test]
    fn a_setting_held_down_is_one_step_from_where_it_began_to_where_it_ended() {
        let mut j = Journal::default();
        j.watch_settings(&radius(0.2), true);
        // A slider dragged: the value moves each frame with the button down, and nothing is noted.
        for r in [0.25, 0.3, 0.4] {
            j.watch_settings(&radius(r), false);
        }
        assert!(!j.can(false));
        // Let go: one step.
        j.watch_settings(&radius(0.4), true);
        j.watch_settings(&radius(0.4), true);
        assert_eq!(j.take(false), Some(Mark::Settings { before: Box::new(radius(0.2)), after: Box::new(radius(0.4)) }));
        assert_eq!(j.take(false), None);
    }

    #[test]
    fn what_the_journal_put_back_is_not_a_change_and_a_change_drops_the_redo() {
        let mut j = Journal::default();
        j.watch_settings(&radius(0.2), true);
        j.watch_settings(&radius(0.3), true);
        let m = j.take(false).unwrap();
        j.went(false, m.clone());
        // The window puts the radius back as the mark says and says so: no new mark, and the redo stays.
        j.saw_settings(radius(0.2));
        j.watch_settings(&radius(0.2), true);
        assert!(j.can(true) && !j.can(false));
        assert_eq!(j.take(true), Some(m.clone()));
        j.keep(true, m);
        // A new setting is new work: the redo goes.
        j.watch_settings(&radius(0.5), true);
        assert!(!j.can(true));
        assert_eq!(j.take(false), Some(Mark::Settings { before: Box::new(radius(0.2)), after: Box::new(radius(0.5)) }));
    }

    #[test]
    fn another_object_has_its_own_layer_and_that_is_not_a_change_of_settings() {
        let mut j = Journal::default();
        j.watch_settings(&Working { object: 1, layer: Some(2), ..Working::default() }, true);
        j.watch_settings(&Working { object: 2, layer: None, ..Working::default() }, true);
        assert!(!j.can(false));
        // A layer picked on the same object is.
        j.watch_settings(&Working { object: 2, layer: Some(0), ..Working::default() }, true);
        assert!(j.can(false));
    }

    #[test]
    fn a_curve_goes_back_a_change_at_a_time_among_the_steps_and_settings() {
        let mut j = Journal::default();
        j.watch(1, None, pick(1));
        j.watch_settings(&Working::default(), true);
        j.watch_curve(Kind::Tube, 1, &curve_of(0), true);
        // Two points, one at a time, a stroke between them, then a setting.
        j.watch_curve(Kind::Tube, 1, &curve_of(1), true);
        j.watch(1, Some(10), pick(1));
        j.watch_curve(Kind::Tube, 1, &curve_of(2), true);
        j.watch_settings(&radius(0.4), true);
        // The same again with nothing new, and a curve that is being dragged, add nothing.
        j.watch_curve(Kind::Tube, 1, &curve_of(2), true);
        j.watch_curve(Kind::Tube, 1, &curve_of(3), false);
        assert!(matches!(j.take(false), Some(Mark::Settings { .. })));
        let Some(Mark::Curve { kind, owner, before, after }) = j.take(false) else { panic!("the second point") };
        assert_eq!((kind, owner), (Kind::Tube, 1));
        assert!(before.differs(&curve_of(2)) && !after.differs(&curve_of(2)));
        assert_eq!(j.take(false), Some(Mark::Step { object: 1, step: 10 }));
        let Some(Mark::Curve { before, after, .. }) = j.take(false) else { panic!("the first point") };
        assert!(before.differs(&curve_of(1)) && !after.differs(&curve_of(1)));
        assert_eq!(j.take(false), None);
    }

    #[test]
    fn a_curve_is_one_change_when_the_point_is_let_go_and_a_new_one_drops_the_redo() {
        let mut j = Journal::default();
        j.watch_curve(Kind::Lathe, 1, &curve_of(2), true);
        // A point dragged round: moved each frame with the button down.
        let mut e = curve_of(2);
        for x in [0.5, 1.0, 1.5] {
            e.pts[1].p.y = x;
            j.watch_curve(Kind::Lathe, 1, &e, false);
        }
        assert!(!j.can(false));
        j.watch_curve(Kind::Lathe, 1, &e, true);
        let m = j.take(false).unwrap();
        j.went(false, m.clone());
        assert!(j.can(true));
        // Put back by the journal, so the window forgets what it had seen and takes the curve as it finds it.
        j.forget_curve(Kind::Lathe);
        j.watch_curve(Kind::Lathe, 1, &curve_of(2), true);
        assert!(j.can(true) && !j.can(false));
        j.watch_curve(Kind::Lathe, 1, &curve_of(3), true);
        assert!(!j.can(true));
        // Another object's curve is a new curve, not a change of this one.
        j.watch_curve(Kind::Lathe, 2, &curve_of(0), true);
        assert!(matches!(j.take(false), Some(Mark::Curve { owner: 1, .. })));
        assert_eq!(j.take(false), None);
    }

    #[test]
    fn a_mark_brings_the_view_it_was_made_in_back_either_way() {
        let mut j = Journal::default();
        j.watch(1, None, pick(1));
        j.set_view(view(4.0));
        j.watch_settings(&radius(0.2), true);
        j.set_view(view(2.0));
        j.watch(1, Some(7), pick(1));
        // The camera moved on again, and nothing is noted for that.
        j.set_view(view(9.0));
        j.watch(1, Some(7), pick(1));
        let m = j.take(false).unwrap();
        j.went(false, m);
        assert_eq!(j.take_carried(), Some(view(2.0)));
        assert_eq!(j.take_carried(), None);
        j.watch_settings(&radius(0.3), true);
        j.set_view(view(1.0));
        j.watch_settings(&radius(0.4), true);
        // Redo carries it out in the view it was made in too, and a mark kept waiting keeps its view.
        let m = j.take(false).unwrap();
        j.went(false, m);
        assert_eq!(j.take_carried(), Some(view(1.0)));
        let m = j.take(true).unwrap();
        j.keep(true, m);
        let m = j.take(true).unwrap();
        j.went(true, m);
        assert_eq!(j.take_carried(), Some(view(1.0)));
    }

    #[test]
    fn a_cleared_journal_forgets_the_settings_and_the_curves_it_had_seen() {
        let mut j = Journal::default();
        j.watch_settings(&radius(0.2), true);
        j.watch_curve(Kind::Tube, 1, &curve_of(2), true);
        j.clear();
        j.watch_settings(&radius(0.9), true);
        j.watch_curve(Kind::Tube, 1, &curve_of(0), true);
        assert!(!j.can(false));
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
