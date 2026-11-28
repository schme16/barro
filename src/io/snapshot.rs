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
#[derive(Default)]
pub struct PageCache<T: Copy + Send + Sync> {
    pages: Vec<Arc<[T]>>,
    /// Pages that changed since their piece was copied.
    stale: Vec<bool>,
    verts: usize,
}

/// The values as of one moment, cheap to hold and to send to a worker.
pub struct PageSnap<T: Copy + Send + Sync> {
    pages: Vec<Arc<[T]>>,
}

impl<T: Copy + Send + Sync> PageCache<T> {
    /// A cache already holding `pos`, so the first save has nothing left to copy.
    pub fn build(pos: &[T]) -> PageCache<T> {
        let pages: Vec<Arc<[T]>> = pos.par_chunks(PAGE).map(Arc::from).collect();
        PageCache { stale: vec![false; pages.len()], pages, verts: pos.len() }
    }

    /// Pages of the mesh that moved (or might have). Call it with each frame's changed pages.
    pub fn note(&mut self, pages: &[usize]) {
        for &p in pages {
            if let Some(s) = self.stale.get_mut(p) {
                *s = true;
            }
        }
    }

    /// Copies up to `budget` of the noted pages now, so that a save finds few left. Called a little at
    /// a time while the pen rests, it keeps even a whole-model smooth from landing on one frame.
    pub fn top_up(&mut self, pos: &[T], budget: usize) {
        if self.verts != pos.len() {
            return;
        }
        let mut left = budget;
        for i in 0..self.stale.len() {
            if left == 0 {
                break;
            }
            if self.stale[i] {
                self.pages[i] = Arc::from(&pos[i * PAGE..((i + 1) * PAGE).min(pos.len())]);
                self.stale[i] = false;
                left -= 1;
            }
        }
    }

    /// The points now: only the noted pages are copied, a page per core. A cache that doesn't
    /// match the mesh (never built, or the mesh was replaced) is built whole.
    pub fn snapshot(&mut self, pos: &[T]) -> PageSnap<T> {
        if self.verts != pos.len() {
            *self = PageCache::build(pos);
        } else {
            let todo: Vec<usize> = self.stale.iter().enumerate().filter(|(_, s)| **s).map(|(i, _)| i).collect();
            let copy = |&i: &usize| (i, Arc::from(&pos[i * PAGE..((i + 1) * PAGE).min(pos.len())]));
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
    fn a_different_sized_mesh_starts_over() {
        let mut cache = PageCache::build(&line(PAGE * 2));
        let bigger = line(PAGE * 3 + 1);
        assert_eq!(cache.snapshot(&bigger).flatten(), bigger);
        cache = PageCache::default();
        assert_eq!(cache.snapshot(&bigger).flatten(), bigger);
    }
}
