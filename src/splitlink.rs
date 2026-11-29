//! A split's new object goes where the step that made it goes.
//!
//! Splitting a face set off makes one undo step on the object it was cut from (the mesh without the piece) and a new object
//! for the piece. Undoing that step takes the piece away again and redoing it brings the piece back, as the same object
//! with the history it had, so the two are one step to whoever does it. The link is by step number, so it follows the step
//! through scrubbing, and it ends when the step is let go (for the budget, or because new work ended what was undone).
//!
//! The same goes for the panel's folders: a step that moved objects about or put them in a folder is a mark on the history of the object in
//! hand (it changes nothing in that object), and undoing it puts the panel back as it was.
//!
//! Nothing here touches the window or the card, so it is tested without either.

use crate::history::{History, Place};
use crate::objects::{Layout, Object, Objects};

struct Link {
    /// The object the piece was cut from, and the step on its history that did it.
    parent: u64,
    step: u64,
    /// The object that is the piece. While the step is undone it sits in `held`, with the place it had in the list.
    piece: u64,
    held: Option<(usize, Object)>,
    /// The other way round: the object is one a step used up (the second of a boolean), so it is held away while the step is done
    /// and in the list while it is undone.
    consumed: bool,
}

#[derive(Default)]
pub struct Splits {
    links: Vec<Link>,
    arrangements: Vec<Arrange>,
}

/// What a [`Splits::sync`] changed in the list of objects, by object number.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Moved {
    pub taken: Vec<u64>,
    pub returned: Vec<u64>,
    /// The panel's folders or order were put back or done again.
    pub arranged: bool,
}

impl Moved {
    pub fn any(&self) -> bool {
        !(self.taken.is_empty() && self.returned.is_empty()) || self.arranged
    }
}

/// A step that arranged the panel: how it was before and after, and which of the two it is in now.
struct Arrange {
    parent: u64,
    step: u64,
    before: Layout,
    after: Layout,
    applied: bool,
}

impl Splits {
    /// A piece (`piece`) was just cut off object `parent`, and `step` is the step on the parent's history that did it.
    pub fn add(&mut self, parent: u64, step: u64, piece: u64) {
        self.links.push(Link { parent, step, piece, held: None, consumed: false });
    }

    /// An object (`object`, which stood at `at` in the list and has been taken out of it) was used up by `step` on the history of
    /// `parent`: undoing the step brings it back, redoing takes it away again.
    pub fn add_consumed(&mut self, parent: u64, step: u64, at: usize, object: Object) {
        let piece = object.id;
        self.links.push(Link { parent, step, piece, held: Some((at, object)), consumed: true });
    }

    /// The panel was arranged (objects moved or put in folders) by `step` on the history of `parent`: `before` and `after` are how it stood.
    pub fn add_arrangement(&mut self, parent: u64, step: u64, before: Layout, after: Layout) {
        self.arrangements.push(Arrange { parent, step, before, after, applied: true });
    }

    /// The histories of the pieces that are held away (they weigh in the undo memory like any other).
    pub fn histories_mut(&mut self) -> impl Iterator<Item = &mut History> {
        self.links.iter_mut().filter_map(|l| l.held.as_mut()).filter_map(|(_, o)| o.parked.as_mut().map(|s| &mut s.history))
    }

    pub fn histories(&self) -> impl Iterator<Item = &History> {
        self.links.iter().filter_map(|l| l.held.as_ref()).filter_map(|(_, o)| o.parked.as_ref().map(|s| &s.history))
    }

    /// Once a frame, after the history has been updated: pieces whose step is undone leave the list, pieces whose step is done again
    /// come back, and links whose step or object has gone are forgotten (with the piece they held). `active` is the active
    /// object's history, which lives in the window and not in the list.
    pub fn sync(&mut self, objs: &mut Objects, active: &History) -> Moved {
        let mut out = Moved::default();
        let mut links = std::mem::take(&mut self.links);
        links.retain_mut(|l| {
            let Some(parent) = objs.index_of(l.parent) else { return false };
            let history = if parent == objs.active { Some(active) } else { objs.list[parent].parked.as_ref().map(|s| &s.history) };
            let Some(place) = history.map(|h| h.place(l.step)) else { return true };
            match place {
                Place::Gone => return false,
                Place::Done | Place::Undone => {}
                _ => return true,
            }
            // Whether the object belongs in the list now: a split's piece while its step is done, a used-up object while it is undone.
            let want = (place == Place::Done) != l.consumed;
            match (want, l.held.is_some()) {
                (false, false) => match objs.index_of(l.piece) {
                    None => return false,
                    // The piece is in hand; the history it would have to come out of isn't, so this can wait.
                    Some(at) if at == objs.active => {}
                    Some(at) => {
                        let object = objs.list.remove(at);
                        if objs.active > at {
                            objs.active -= 1;
                        }
                        out.taken.push(l.piece);
                        l.held = Some((at, object));
                    }
                },
                (true, true) => {
                    let (at, object) = l.held.take().expect("checked");
                    let at = at.min(objs.list.len());
                    objs.list.insert(at, object);
                    if objs.active >= at {
                        objs.active += 1;
                    }
                    out.returned.push(l.piece);
                }
                _ => {}
            }
            true
        });
        // Links made while this ran (none can be, but keep what is there) go after.
        links.append(&mut self.links);
        self.links = links;
        let mut arrangements = std::mem::take(&mut self.arrangements);
        arrangements.retain_mut(|a| {
            let Some(parent) = objs.index_of(a.parent) else { return false };
            let history = if parent == objs.active { Some(active) } else { objs.list[parent].parked.as_ref().map(|s| &s.history) };
            let Some(place) = history.map(|h| h.place(a.step)) else { return true };
            match (place, a.applied) {
                (Place::Gone, _) => return false,
                (Place::Undone, true) => {
                    objs.restore(&a.before);
                    a.applied = false;
                    out.arranged = true;
                }
                (Place::Done, false) => {
                    objs.restore(&a.after);
                    a.applied = true;
                    out.arranged = true;
                }
                _ => {}
            }
            true
        });
        arrangements.append(&mut self.arrangements);
        self.arrangements = arrangements;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::Slot;
    use crate::io::snapshot::PageCache;
    use crate::mesh::SculptMesh;

    fn slot() -> Slot {
        let mesh = SculptMesh::icosphere(1, 1.0);
        let pos_cache = PageCache::build(&mesh.pos);
        Slot { mesh, level: 0, history: History::new(1 << 30, || {}), pos_cache, mask_cache: PageCache::default(), mask_epoch: 0, layer_cache: Default::default() }
    }

    /// A scene of a model with a piece cut off it, as the window makes one, and the history the split step is on.
    fn split_scene() -> (Objects, History, u64, u64, u64) {
        let mut objs = Objects::new("Model");
        let mut hist = History::new(1 << 30, || {});
        let mesh = SculptMesh::icosphere(1, 1.0);
        hist.push_topology(crate::history::MeshData::of(&mesh), crate::history::MeshData::of(&mesh));
        let step = hist.newest().expect("the split step");
        let at = objs.add("Model part", slot());
        let (parent, piece) = (objs.list[0].id, objs.list[at].id);
        (objs, hist, parent, step, piece)
    }

    /// Undoes or redoes the one step, the way the window's history does it.
    fn go(h: &mut History, redo: bool) {
        let mut mesh = SculptMesh::icosphere(1, 1.0);
        let mut dirty = crate::brush::Dirty::default();
        dirty.begin(mesh.pos.len());
        h.request(redo);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let u = h.update(&mut mesh, &mut dirty);
            if h.idle() && !u.more {
                return;
            }
            assert!(std::time::Instant::now() < end, "the history never settled");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    fn undoing_a_split_takes_its_new_object_away_and_redoing_brings_it_back() {
        let (mut objs, mut hist, parent, step, piece) = split_scene();
        let mut splits = Splits::default();
        splits.add(parent, step, piece);
        assert!(!splits.sync(&mut objs, &hist).any(), "nothing moves while the step is done");
        assert_eq!(objs.len(), 2);

        go(&mut hist, false);
        let moved = splits.sync(&mut objs, &hist);
        assert_eq!(moved, Moved { taken: vec![piece], returned: vec![], arranged: false });
        assert_eq!(objs.len(), 1);
        assert_eq!(splits.histories().count(), 1, "the piece is held, history and all");
        assert!(!splits.sync(&mut objs, &hist).any(), "a second look changes nothing");

        go(&mut hist, true);
        let moved = splits.sync(&mut objs, &hist);
        assert_eq!(moved, Moved { taken: vec![], returned: vec![piece], arranged: false });
        assert_eq!(objs.len(), 2);
        assert_eq!(objs.list[1].id, piece, "back in its own place");
        assert_eq!(splits.histories().count(), 0);
    }

    #[test]
    fn a_marker_step_carries_an_extracted_shell_away_and_back() {
        // An extract changes nothing in the model: its step is a marker, and the shell comes and goes with it all the same.
        let mut objs = Objects::new("Model");
        let mut hist = History::new(1 << 30, || {});
        hist.push_marker("Extract as a shell");
        let step = hist.newest().expect("the marker step");
        let at = objs.add("Model shell", slot());
        let (parent, shell) = (objs.list[0].id, objs.list[at].id);
        let mut splits = Splits::default();
        splits.add(parent, step, shell);
        for _ in 0..2 {
            go(&mut hist, false);
            assert_eq!(splits.sync(&mut objs, &hist), Moved { taken: vec![shell], returned: vec![], arranged: false });
            assert_eq!(objs.len(), 1);
            go(&mut hist, true);
            assert_eq!(splits.sync(&mut objs, &hist), Moved { taken: vec![], returned: vec![shell], arranged: false });
            assert_eq!(objs.len(), 2);
        }
    }

    #[test]
    fn marker_steps_pack_and_walk_like_any_other() {
        // The first marker is packed once a second step lands on it; it must come back from that as it went in.
        let mut hist = History::new(1 << 30, || {});
        hist.push_marker("one");
        let first = hist.newest().unwrap();
        hist.push_marker("two");
        let second = hist.newest().unwrap();
        for _ in 0..2 {
            go(&mut hist, false);
        }
        assert_eq!((hist.place(first), hist.place(second)), (Place::Undone, Place::Undone));
        for _ in 0..2 {
            go(&mut hist, true);
        }
        assert_eq!((hist.place(first), hist.place(second)), (Place::Done, Place::Done));
        assert_eq!((hist.name_at(0), hist.name_at(1)), ("one", "two"));
    }

    #[test]
    fn the_piece_keeps_its_place_and_the_active_object_stays_active() {
        let (mut objs, mut hist, parent, step, piece) = split_scene();
        // A third object after the piece, and the parent in hand.
        objs.add_at(2, "Other", slot());
        let other = objs.list[2].id;
        let mut splits = Splits::default();
        splits.add(parent, step, piece);
        go(&mut hist, false);
        splits.sync(&mut objs, &hist);
        assert_eq!(objs.list.iter().map(|o| o.id).collect::<Vec<_>>(), [parent, other]);
        assert_eq!(objs.list[objs.active].id, parent);
        go(&mut hist, true);
        splits.sync(&mut objs, &hist);
        assert_eq!(objs.list.iter().map(|o| o.id).collect::<Vec<_>>(), [parent, piece, other]);
        assert_eq!(objs.list[objs.active].id, parent);
    }

    #[test]
    fn new_work_after_the_undo_lets_the_held_piece_go() {
        let (mut objs, mut hist, parent, step, piece) = split_scene();
        let mut splits = Splits::default();
        splits.add(parent, step, piece);
        go(&mut hist, false);
        splits.sync(&mut objs, &hist);
        assert_eq!(splits.histories().count(), 1);
        // A new step ends what was undone, so the split can't be redone and the piece has nowhere to come back to.
        let mesh = SculptMesh::icosphere(1, 1.0);
        hist.push_topology(crate::history::MeshData::of(&mesh), crate::history::MeshData::of(&mesh));
        assert!(!splits.sync(&mut objs, &hist).any());
        assert_eq!(splits.histories().count(), 0);
        assert_eq!(objs.len(), 1);
    }

    #[test]
    fn a_piece_in_hand_stays_until_its_parent_is_back_in_hand() {
        let (mut objs, mut hist, parent, step, piece) = split_scene();
        let mut splits = Splits::default();
        splits.add(parent, step, piece);
        go(&mut hist, false);
        // The piece is the active object (the parent is parked with `hist` as its history in the real window; here the
        // parent's history is looked up where it would be, in its slot).
        objs.active = 1;
        let mut parked = slot();
        parked.history = hist;
        objs.list[0].parked = Some(parked);
        objs.list[1].parked = None;
        let idle = History::new(1 << 30, || {});
        assert!(!splits.sync(&mut objs, &idle).any());
        assert_eq!(objs.len(), 2);
    }

    #[test]
    fn an_object_a_step_used_up_goes_with_the_step_and_comes_back_with_its_undo() {
        let (mut objs, mut hist, parent, step, second) = split_scene();
        // The second object, as the step took it out of the list.
        let at = objs.list.iter().position(|o| o.id == second).unwrap();
        let object = objs.list.remove(at);
        let mut splits = Splits::default();
        splits.add_consumed(parent, step, at, object);
        assert_eq!(objs.len(), 1);
        assert!(!splits.sync(&mut objs, &hist).any(), "nothing moves while the step is done");
        assert_eq!(splits.histories().count(), 1, "the used-up object is held, history and all");

        go(&mut hist, false);
        let moved = splits.sync(&mut objs, &hist);
        assert_eq!(moved, Moved { taken: vec![], returned: vec![second], arranged: false });
        assert_eq!(objs.list.iter().map(|o| o.id).collect::<Vec<_>>(), [parent, second]);

        go(&mut hist, true);
        let moved = splits.sync(&mut objs, &hist);
        assert_eq!(moved, Moved { taken: vec![second], returned: vec![], arranged: false });
        assert_eq!(objs.len(), 1);
    }

    #[test]
    fn arranging_the_panel_is_one_step_and_goes_back_with_it() {
        let (mut objs, mut hist, parent, _, piece) = split_scene();
        let before = objs.layout();
        objs.group(&[parent, piece], "Pair");
        let after = objs.layout();
        hist.push_marker("Group");
        let step = hist.newest().expect("the mark");
        let mut splits = Splits::default();
        splits.add_arrangement(parent, step, before.clone(), after.clone());
        assert!(!splits.sync(&mut objs, &hist).any(), "nothing moves while the step is done");

        go(&mut hist, false);
        let moved = splits.sync(&mut objs, &hist);
        assert!(moved.arranged && moved.taken.is_empty());
        assert!(objs.folders.is_empty() && objs.layout() == before);
        assert!(!splits.sync(&mut objs, &hist).any(), "a second look changes nothing");

        go(&mut hist, true);
        assert!(splits.sync(&mut objs, &hist).arranged);
        assert_eq!(objs.layout(), after);
    }
}
