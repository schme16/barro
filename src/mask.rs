//! The mask: a value from 0 (free) to 1 (fully protected) on every vertex. Masked clay doesn't move
//! under any brush, and the view shows it darker, so you can see what's safe.
//!
//! Nothing is allocated until the first mask stroke, so a model that's never masked pays no memory
//! and the brushes' check is one comparison. The values follow the mesh's vertex order, which only
//! changes when the mesh is rebuilt (a new sphere, later a remesh, which must carry the mask over).

#[derive(Default)]
pub struct Mask {
    v: Vec<f32>,
    /// Counts the times the values were replaced whole, so a save knows its copy of them is stale.
    epoch: u32,
}

#[allow(dead_code)] // the mask tools (clear, invert, hide) build on the whole of it
impl Mask {
    /// How much of vertex `i` is masked, 0..1.
    #[inline]
    pub fn get(&self, i: usize) -> f32 {
        self.v.get(i).copied().unwrap_or(0.0)
    }

    /// What a brush may move of vertex `i`: 1 when free, 0 when fully masked.
    #[inline]
    pub fn free(&self, i: usize) -> f32 {
        1.0 - self.get(i)
    }

    /// Whether any vertex has been masked since the mask was made (or last cleared).
    pub fn is_empty(&self) -> bool {
        self.v.is_empty()
    }

    /// Makes room for `n` vertices; a no-op once there is.
    pub fn ensure(&mut self, n: usize) {
        if self.v.len() != n {
            self.v = vec![0.0; n];
            self.epoch += 1;
        }
    }

    /// Room for `n` vertices when a mask is kept: the new ones are free. (Without a mask there's nothing to keep room for.)
    pub fn grow(&mut self, n: usize) {
        if !self.v.is_empty() && self.v.len() < n {
            self.v.resize(n, 0.0);
        }
    }

    /// Room for `n` more values when a mask is kept.
    pub fn reserve(&mut self, n: usize) {
        if !self.v.is_empty() {
            self.v.reserve(n);
        }
    }

    pub fn set(&mut self, i: usize, value: f32) {
        self.v[i] = value.clamp(0.0, 1.0);
    }

    /// Drops the mask altogether, giving the memory back.
    pub fn clear(&mut self) {
        self.v = Vec::new();
        self.epoch += 1;
    }

    /// Changes whenever the values are replaced whole (made, cleared, installed); single vertices set later don't count.
    pub fn epoch(&self) -> u32 {
        self.epoch
    }

    /// The raw values, empty when nothing was ever masked.
    pub fn values(&self) -> &[f32] {
        &self.v
    }

    /// The mask as the layers a saved file holds: one named `mask`, or none when nothing is masked.
    pub fn to_layers(&self) -> Vec<crate::io::Layer> {
        if self.v.is_empty() { Vec::new() } else { vec![crate::io::Layer { name: LAYER.into(), values: self.v.clone() }] }
    }

    /// Takes the `mask` layer of a loaded file, if there is one that fits a mesh of `n` vertices.
    pub fn from_layers(layers: Vec<crate::io::Layer>, n: usize) -> Mask {
        let mut mask = Mask::default();
        if let Some(l) = layers.into_iter().find(|l| l.name == LAYER && l.values.len() == n) {
            mask.install(l.values);
        }
        mask
    }

    /// Takes a whole new mask (from a finished operation): all of the mesh's vertices, or nothing.
    pub fn install(&mut self, values: Vec<f32>) {
        self.v = if values.iter().any(|&m| m > 0.0) { values } else { Vec::new() };
        self.epoch += 1;
    }
}

/// What the mask is called among a saved file's layers.
pub const LAYER: &str = "mask";

/// How much one full-strength dab adds to the mask at the brush's centre.
pub const RATE: f32 = 0.6;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unmasked_costs_nothing_and_reads_free() {
        let m = Mask::default();
        assert!(m.is_empty());
        assert_eq!(m.get(123), 0.0);
        assert_eq!(m.free(123), 1.0);
    }

    #[test]
    fn a_saved_mask_comes_back_on_the_same_vertices() {
        use crate::io;
        let dir = io::tests::temp_dir("mask-round-trip");
        let path = dir.join("m.barro");
        let mut scene = io::tests::sample();
        let n = scene.pos.len();
        let mut m = Mask::default();
        m.ensure(n);
        for v in (0..n).step_by(3) {
            m.set(v, 0.25 + (v % 4) as f32 * 0.25);
        }
        scene.layers = m.to_layers();
        io::save(&path, &scene, false, &io::Progress::default()).unwrap();
        let opened = io::open(&path, &io::Progress::default()).unwrap();
        let back = Mask::from_layers(opened.scene.layers, opened.scene.pos.len());
        assert_eq!(back.values(), m.values());
        // Nothing masked, nothing saved; a layer for a different mesh is left alone.
        assert!(Mask::default().to_layers().is_empty());
        let wrong = vec![io::Layer { name: LAYER.into(), values: vec![1.0; n + 1] }];
        assert!(Mask::from_layers(wrong, n).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn values_stay_between_free_and_full() {
        let mut m = Mask::default();
        m.ensure(4);
        m.set(1, 3.0);
        m.set(2, -1.0);
        assert_eq!((m.get(1), m.get(2)), (1.0, 0.0));
        m.clear();
        assert!(m.is_empty());
    }
}
