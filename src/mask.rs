//! The mask: a value from 0 (free) to 1 (fully protected) on every vertex. Masked clay doesn't move
//! under any brush, and the view shows it darker, so you can see what's safe.
//!
//! Nothing is allocated until the first mask stroke, so a model that's never masked pays no memory
//! and the brushes' check is one comparison. The values follow the mesh's vertex order, which only
//! changes when the mesh is rebuilt (a new sphere, later a remesh, which must carry the mask over).

#[derive(Default)]
pub struct Mask {
    v: Vec<f32>,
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
        }
    }

    pub fn set(&mut self, i: usize, value: f32) {
        self.v[i] = value.clamp(0.0, 1.0);
    }

    /// Drops the mask altogether, giving the memory back.
    pub fn clear(&mut self) {
        self.v = Vec::new();
    }

    /// The raw values, empty when nothing was ever masked.
    pub fn values(&self) -> &[f32] {
        &self.v
    }
}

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
