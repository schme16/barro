//! A save's copy of the sculpt, made without a hitch.
//!
//! Copying 5 million triangles and their points on the UI thread took 45 ms, a stutter every
//! autosave. The triangles never change while you sculpt, so the mesh and the worker share one
//! `Arc` of them. The points (and the mask, which has a value per point) do change, so a
//! [`PageCache`] keeps a copy in page-sized pieces: a snapshot is a list of shared pieces, and only
//! the pages a brush touched since the last one are copied afresh. The worker stitches the pieces
//! into one list while the window carries on.

use std::sync::Arc;

use rayon::prelude::*;

use crate::mesh::PAGE;

/// Where the points (or any per-point values) were at the last snapshot, a page at a time.
pub struct PageCache<T: Copy + Send + Sync> {
    pages: Vec<Arc<[T]>>,
    /// Pages that changed since their piece was copied.
    stale: Vec<bool>,
    verts: usize,
    /// Values in a page: [`PAGE`] for one a point, three times that for a channel of three numbers a point.
    page: usize,
}

impl<T: Copy + Send + Sync> Default for PageCache<T> {
    fn default() -> Self {
        PageCache::with_page(PAGE)
    }
}

/// The values as of one moment, cheap to hold and to send to a worker.
pub struct PageSnap<T: Copy + Send + Sync> {
    pages: Vec<Arc<[T]>>,
}

impl<T: Copy + Send + Sync> PageCache<T> {
    /// An empty cache whose pages are `page` values each (a page of the mesh is `PAGE * stride` of a channel).
    pub fn with_page(page: usize) -> PageCache<T> {
        PageCache { pages: Vec::new(), stale: Vec::new(), verts: 0, page }
    }

    /// A cache already holding `pos`, so the first save has nothing left to copy.
    pub fn build(pos: &[T]) -> PageCache<T> {
        PageCache::build_paged(pos, PAGE)
    }

    /// As [`build`](Self::build), for values that come `page` to a page of the mesh.
    pub fn build_paged(pos: &[T], page: usize) -> PageCache<T> {
        let pages: Vec<Arc<[T]>> = pos.par_chunks(page).map(Arc::from).collect();
        PageCache { stale: vec![false; pages.len()], pages, verts: pos.len(), page }
    }

    /// Pages of the mesh that moved (or might have). Call it with each frame's changed pages.
    pub fn note(&mut self, pages: &[usize]) {
        for &p in pages {
            if let Some(s) = self.stale.get_mut(p) {
                *s = true;
            }
        }
    }

    /// Starts a cache for `len` values with every page still to copy, for [`top_up`](Self::top_up) to fill a little at a time.
    fn start(&mut self, len: usize) {
        let pages = len.div_ceil(self.page);
        let none: Arc<[T]> = Arc::from(Vec::new());
        self.pages = vec![none; pages];
        self.stale = vec![true; pages];
        self.verts = len;
    }

    /// Copies up to `budget` of the noted pages now, so that a save finds few left. Called a little at
    /// a time while the pen rests, it keeps even a whole-model smooth from landing on one frame.
    pub fn top_up(&mut self, pos: &[T], budget: usize) {
        if self.verts == 0 && !pos.is_empty() {
            // Nothing copied yet: every page is still to do, a few at a time from here.
            self.start(pos.len());
        }
        if self.verts != pos.len() {
            return;
        }
        let mut left = budget;
        for i in 0..self.stale.len() {
            if left == 0 {
                break;
            }
            if self.stale[i] {
                self.pages[i] = Arc::from(&pos[i * self.page..((i + 1) * self.page).min(pos.len())]);
                self.stale[i] = false;
                left -= 1;
            }
        }
    }

    /// The points now: only the noted pages are copied, a page per core. A cache that doesn't
    /// match the mesh (never built, or the mesh was replaced) is built whole.
    pub fn snapshot(&mut self, pos: &[T]) -> PageSnap<T> {
        if self.verts != pos.len() {
            *self = PageCache::build_paged(pos, self.page);
        } else {
            let page = self.page;
            let todo: Vec<usize> = self.stale.iter().enumerate().filter(|(_, s)| **s).map(|(i, _)| i).collect();
            let copy = |&i: &usize| (i, Arc::from(&pos[i * page..((i + 1) * page).min(pos.len())]));
            // A stroke's worth of pages is quicker on this thread than waking the others.
            let fresh: Vec<(usize, Arc<[T]>)> = if todo.len() < 256 { todo.iter().map(copy).collect() } else { todo.par_iter().map(copy).collect() };
            for (i, piece) in fresh {
                self.pages[i] = piece;
                self.stale[i] = false;
            }
        }
        PageSnap { pages: self.pages.clone() }
    }
}

impl<T: Copy + Send + Sync> PageSnap<T> {
    /// How many values it holds.
    pub fn len(&self) -> usize {
        self.pages.iter().map(|p| p.len()).sum()
    }

    /// One list of the points, for a worker to write.
    pub fn flatten(&self) -> Vec<T> {
        let mut all = Vec::with_capacity(self.pages.iter().map(|p| p.len()).sum());
        for p in &self.pages {
            all.extend_from_slice(p);
        }
        all
    }
}

impl<T: Copy + Send + Sync> PageSnap<T> {
    /// The pieces, in order (a page a piece).
    #[cfg(test)]
    pub fn pages(&self) -> &[Arc<[T]>] {
        &self.pages
    }
}

/// A [`PageCache`] for each channel of a mesh's `Layers` (the sculpt layers' base and offsets), so a save with layers copies only the pages a
/// brush touched, as it does for the points. A channel is known by its `Layers::id`: one added, put back or replaced whole starts a copy of its
/// own (the others keep theirs), and a mesh swapped for another one starts them all over (the owner drops this then).
#[derive(Default)]
pub struct ChannelCaches {
    list: Vec<(u64, PageCache<f32>)>,
}

impl ChannelCaches {
    /// Puts the caches in the channels' order, keeping each channel's own (by its id) and giving one with none a new, empty cache: a
    /// layer put in, taken out or moved changes who is where, and the bits `note` is given are the channels' places.
    fn align(&mut self, layers: &crate::layers::Layers) {
        if self.list.len() == layers.len() && self.list.iter().enumerate().all(|(i, (id, _))| *id == layers.id(i)) {
            return;
        }
        let mut old = std::mem::take(&mut self.list);
        for i in 0..layers.len() {
            let id = layers.id(i);
            let cache = match old.iter().position(|(o, _)| *o == id) {
                Some(k) => old.swap_remove(k).1,
                None => PageCache::with_page(PAGE * layers.channel(i).stride),
            };
            self.list.push((id, cache));
        }
    }

    /// Pages of the mesh that moved (or might have), for the channels `channels` says were written (a bit each, as `Dirty::layer_rows`).
    pub fn note(&mut self, layers: &crate::layers::Layers, pages: &[usize], channels: u64) {
        self.align(layers);
        for (i, (_, c)) in self.list.iter_mut().enumerate() {
            if channels & (1 << i.min(63)) != 0 {
                c.note(pages);
            }
        }
    }

    /// A little of the next save's copying, as [`PageCache::top_up`]: a channel with no copy yet (a layer just made) has its pages come
    /// across a few a frame, not all on the save's.
    pub fn top_up(&mut self, layers: &crate::layers::Layers, budget: usize) {
        self.align(layers);
        for (i, (_, c)) in self.list.iter_mut().enumerate() {
            c.top_up(&layers.channel(i).values, budget);
        }
    }

    /// Every channel as it is now, bottom to top. Channels this hasn't seen are copied whole; the ones it has, only where they moved.
    pub fn snapshot(&mut self, layers: &crate::layers::Layers) -> Vec<PageSnap<f32>> {
        self.align(layers);
        self.list.iter_mut().enumerate().map(|(i, (_, c))| c.snapshot(&layers.channel(i).values)).collect()
    }
}

/// Tells the save's copies that these pages of the mesh moved (and the channels of the sculpt layers a bit each, as `Dirty::layer_rows`).
/// The window calls it at the end of a frame with what the frame listed, and again just before a copy is taken with everything changed so
/// far, because an undo or a dynamic topology step lands earlier in the frame than the list does, and a copy taken between would miss it.
pub fn note_moved(pos: &mut PageCache<glam::Vec3>, mask: &mut PageCache<f32>, layer_cache: &mut ChannelCaches, layers: &crate::layers::Layers, pages: &[usize], channels: u64) {
    pos.note(pages);
    mask.note(pages);
    layer_cache.note(layers, pages, channels);
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    fn line(n: usize) -> Vec<Vec3> {
        (0..n).map(|i| Vec3::new(i as f32, 0.0, 1.0)).collect()
    }

    #[test]
    fn first_snapshot_matches_and_only_noted_pages_are_copied() {
        let mut pos = line(PAGE * 5 + 17);
        let mut cache = PageCache::default();
        let a = cache.snapshot(&pos);
        assert_eq!(a.flatten(), pos);
        // Move a point on page 2 and say so; move one on page 4 and don't.
        pos[PAGE * 2 + 3].y = 9.0;
        pos[PAGE * 4].y = 7.0;
        cache.note(&[2]);
        let b = cache.snapshot(&pos);
        let flat = b.flatten();
        assert_eq!(flat[PAGE * 2 + 3].y, 9.0);
        assert_eq!(flat[PAGE * 4].y, 0.0, "a page nobody noted isn't looked at");
        // The older snapshot is untouched by the newer one.
        assert_eq!(a.flatten()[PAGE * 2 + 3].y, 0.0);
        // Untouched pages are shared, not copied.
        assert!(Arc::ptr_eq(&a.pages[0], &b.pages[0]));
        assert!(!Arc::ptr_eq(&a.pages[2], &b.pages[2]));
        // Topping up copies a few pages ahead of the save, and the save then has less to do.
        pos[PAGE * 4].y = 0.0;
        pos[PAGE].y = 5.0;
        pos[PAGE * 3].y = 5.0;
        cache.note(&[1, 3]);
        cache.top_up(&pos, 1);
        assert_eq!(cache.stale, [false, false, false, true, false, false]);
        assert_eq!(cache.snapshot(&pos).flatten(), pos);
    }

    #[test]
    fn channels_are_kept_by_page_and_a_replaced_one_starts_over() {
        use crate::layers::Layers;
        let n = PAGE * 3 + 5;
        let mut l = Layers::default();
        l.add("base", 3, n, 1.0);
        l.add("layer", 3, n, 0.0);
        let mut caches = ChannelCaches::default();
        let a = caches.snapshot(&l);
        assert_eq!(a.len(), 2);
        assert_eq!(a[1].flatten(), l.channel(1).values);
        // A row on page 1 of the layer moves and is said to.
        l.channel_mut(1).values[(PAGE + 7) * 3 + 2] = 4.0;
        caches.note(&l, &[1], 0b10);
        let b = caches.snapshot(&l);
        assert_eq!(b[1].flatten(), l.channel(1).values);
        assert!(Arc::ptr_eq(&a[0].pages()[1], &b[0].pages()[1]), "the base wasn't touched, so its pages are shared");
        assert!(Arc::ptr_eq(&a[1].pages()[0], &b[1].pages()[0]));
        assert!(!Arc::ptr_eq(&a[1].pages()[1], &b[1].pages()[1]));
        // A channel put in whole (a merge, an undo) is copied whole, with no page said to have moved; the base keeps its pieces.
        let mut fresh = l.channel(1).clone();
        fresh.values[5] = 9.0;
        l.replace(1, fresh);
        let c = caches.snapshot(&l);
        assert_eq!(c[1].flatten(), l.channel(1).values);
        assert!(Arc::ptr_eq(&a[0].pages()[2], &c[0].pages()[2]));
        // A layer taken out and one put in at its place are different channels.
        let gone = l.remove(1);
        l.insert(1, gone);
        let d = caches.snapshot(&l);
        assert_eq!(d[1].flatten(), l.channel(1).values);
        assert!(!Arc::ptr_eq(&c[1].pages()[0], &d[1].pages()[0]));
        assert_eq!(d.len(), 2);
    }

    #[test]
    fn a_different_sized_mesh_starts_over() {
        let mut cache = PageCache::build(&line(PAGE * 2));
        let bigger = line(PAGE * 3 + 1);
        assert_eq!(cache.snapshot(&bigger).flatten(), bigger);
        cache = PageCache::default();
        assert_eq!(cache.snapshot(&bigger).flatten(), bigger);
    }

    /// A tiny deterministic random source, so a failing run can be replayed from its seed.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    /// What a save was taken of, and the model as it stood at that moment, for comparing when the worker is through.
    struct Taken {
        pos: PageSnap<Vec3>,
        mask: PageSnap<f32>,
        layers: Vec<PageSnap<f32>>,
        want_pos: Vec<Vec3>,
        want_mask: Vec<f32>,
        want_layers: Vec<Vec<f32>>,
        frame: usize,
    }

    /// Moves a few points, their mask and their rows of the layers, as a stroke, an undo or a topology step does, listing them in `dirty`.
    fn change(rng: &mut Rng, mesh: &mut crate::mesh::SculptMesh, dirty: &mut crate::brush::Dirty) {
        let n = mesh.pos.len();
        let layers = mesh.layers.len();
        // Now and then a run of points in one page, now and then a few scattered ones.
        let (start, count) = if rng.below(2) == 0 { (rng.below(n), 1 + rng.below(40)) } else { (rng.below(n), 1 + rng.below(3)) };
        let layer = rng.below(layers);
        for v in start..(start + count).min(n) {
            mesh.pos[v] += Vec3::new(rng.below(100) as f32 + 1.0, 0.5, 0.0);
            mesh.mask.set(v, rng.below(100) as f32 / 100.0);
            let c = &mut mesh.layers.channel_mut(layer).values;
            c[v * 3] += 1.0 + rng.below(9) as f32;
            dirty.note(v as u32);
            dirty.note_mask(v as u32);
        }
        dirty.note_layers(1 << layer);
    }

    /// Frames in the order the window runs them: an undo or a topology step lands first, then a save may be taken, then the stroke's dabs, then
    /// the frame's changed pages are listed to the save's copies (and the pen resting tops them up a few at a time). Saves are taken at random
    /// moments, compared a few frames later (when a worker would have written them) against the model as it was when each was taken.
    /// `careful` is the fix: a copy hears of the points moved so far before it is taken.
    fn run(seed: u64, frames: usize, careful: bool) -> Result<(), String> {
        use crate::mesh::SculptMesh;
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut mesh = SculptMesh::icosphere(4, 1.0);
        let n = mesh.pos.len();
        mesh.mask.ensure(n);
        for (i, name) in ["base", "one", "two"].into_iter().enumerate() {
            mesh.layers.add(name, 3, n, i as f32);
        }
        let (mut pos_cache, mut mask_cache, mut layer_cache) = (PageCache::build(&mesh.pos), PageCache::build(mesh.mask.values()), ChannelCaches::default());
        let mut dirty = crate::brush::Dirty::default();
        dirty.begin(n);
        let mut open: Vec<Taken> = Vec::new();
        for frame in 0..frames {
            if rng.below(4) == 0 {
                change(&mut rng, &mut mesh, &mut dirty);
            }
            if rng.below(6) == 0 {
                if careful {
                    note_moved(&mut pos_cache, &mut mask_cache, &mut layer_cache, &mesh.layers, &dirty.pending_pages(), dirty.layer_rows);
                }
                open.push(Taken {
                    pos: pos_cache.snapshot(&mesh.pos),
                    mask: mask_cache.snapshot(mesh.mask.values()),
                    layers: layer_cache.snapshot(&mesh.layers),
                    want_pos: mesh.pos.clone(),
                    want_mask: mesh.mask.values().to_vec(),
                    want_layers: (0..mesh.layers.len()).map(|i| mesh.layers.channel(i).values.clone()).collect(),
                    frame,
                });
            }
            for _ in 0..rng.below(3) {
                change(&mut rng, &mut mesh, &mut dirty);
            }
            dirty.finish(&mut mesh);
            note_moved(&mut pos_cache, &mut mask_cache, &mut layer_cache, &mesh.layers, &dirty.pages, dirty.layer_rows);
            dirty.begin(n);
            if rng.below(3) == 0 {
                pos_cache.top_up(&mesh.pos, 2);
                mask_cache.top_up(mesh.mask.values(), 2);
                layer_cache.top_up(&mesh.layers, 2);
            }
            // A save's worker is through a few frames later: the copy must still be the model as it stood.
            let mut i = 0;
            while i < open.len() {
                if frame >= open[i].frame + 1 + rng.below(4) {
                    let t = open.swap_remove(i);
                    if t.pos.flatten() != t.want_pos {
                        return Err(format!("seed {seed}: points of the save taken in frame {} differ", t.frame));
                    }
                    if t.mask.flatten() != t.want_mask {
                        return Err(format!("seed {seed}: mask of the save taken in frame {} differs", t.frame));
                    }
                    for (c, want) in t.layers.iter().zip(&t.want_layers) {
                        if &c.flatten() != want {
                            return Err(format!("seed {seed}: a layer of the save taken in frame {} differs", t.frame));
                        }
                    }
                } else {
                    i += 1;
                }
            }
        }
        Ok(())
    }

    #[test]
    fn a_save_is_the_model_as_it_stood_whenever_it_was_taken() {
        for seed in 1..=60 {
            if let Err(e) = run(seed, 150, true) {
                panic!("{e}");
            }
        }
    }

    /// Without the fix the same frames lose a change that an undo made earlier in the frame than the save: the harness does catch it.
    #[test]
    fn the_stress_run_catches_a_copy_taken_before_the_frames_changes_are_listed() {
        assert!((1..=60).any(|seed| run(seed, 150, false).is_err()));
    }

    /// Many more frames and seeds, for after touching the save's copy. `cargo test --release save_stress -- --ignored`.
    #[test]
    #[ignore]
    fn save_stress_for_a_long_while() {
        for seed in 1..=3000 {
            if let Err(e) = run(seed, 400, true) {
                panic!("{e}");
            }
        }
    }
}
