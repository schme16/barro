//! The wireframe of a model that came from a quad retopology: each object that still has its pairing (`SculptMesh::quads`) tells the card which of its triangles'
//! edges are a quad's diagonal, so the wireframe leaves them out and a quad shows as a quad (`renderer/quadwire.rs`, `fs_wire`).
//!
//! It runs once a frame and does nothing at all while the wireframe is off. With it on, an object with no pairing costs one `Option` test (and the card's flags
//! are let go of if it had some); one with a pairing costs a hash of the pairing and the hidden bits to know whether the flags are as they were, which for a
//! game-ready model of tens of thousands of quads is a fraction of a millisecond, and a rebuild only when the pairing, the hidden triangles or the card's order
//! of triangles changed. A model of more than [`MOST_TRIS`] triangles is drawn with its diagonals, as a model with no pairing is: that is past anything a quad
//! retopology is asked for, and the rebuild would be a held frame.

use eframe::egui_wgpu::RenderState;

use super::BarroApp;
use crate::mesh::SculptMesh;
use crate::retopo;

/// The most triangles a model has and still gets its quads drawn.
const MOST_TRIS: usize = 600_000;

/// What the flags of a model's wireframe are made from, as one number: the pairing, which triangles are hidden, and whether the card's list is slot for slot.
pub(crate) fn flags_key(mesh: &SculptMesh, pair: &[u32]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ (mesh.tris.len() as u64) ^ (u64::from(crate::renderer::slot_order(mesh)) << 62);
    let mut mix = |w: u64| {
        h = (h ^ w).wrapping_mul(0x0000_0100_0000_01b3);
        h ^= h >> 29;
    };
    for &p in pair {
        mix(p as u64);
    }
    if mesh.hide.any() {
        for &w in mesh.hide.bits().iter() {
            mix(w);
        }
    }
    h
}

/// The pairing a mesh draws as quads, if it has one that still holds and the mesh is not too big (see [`MOST_TRIS`]), and what its flags are made from.
pub(crate) fn quads_shown(mesh: &mut SculptMesh) -> Option<(std::sync::Arc<Vec<u32>>, u64)> {
    if !mesh.settle_quads() || mesh.tris.len() > MOST_TRIS {
        return None;
    }
    let pair = mesh.quads.as_ref()?.pair.clone();
    let key = flags_key(mesh, &pair);
    Some((pair, key))
}

/// The flags of a mesh in the order the card has its triangles (see `retopo::diagonal_flags`).
pub(crate) fn flags_of(mesh: &SculptMesh, pair: &[u32]) -> Vec<u32> {
    retopo::diagonal_flags(&mesh.tris, pair, &|t| mesh.hide.tri(t), !crate::renderer::slot_order(mesh))
}

impl BarroApp {
    /// Brings every object's quad flags on the card up to its pairing, while the wireframe is on.
    pub(super) fn quad_wire_upkeep(&mut self, rs: &RenderState) {
        if !self.view.wire {
            return;
        }
        let Some(r) = self.renderer.as_mut() else { return };
        // A list of triangles on its way changes the order the flags go by when it lands; they follow once it has.
        if r.streaming() || r.indexing() {
            return;
        }
        let mut changed = false;
        for i in 0..self.objs.len() {
            let active = i == self.objs.active;
            let id = if active { None } else { Some(self.objs.list[i].id) };
            let mesh = if active {
                &mut self.mesh
            } else {
                match self.objs.list[i].parked.as_mut() {
                    Some(slot) => &mut slot.mesh,
                    None => continue,
                }
            };
            if mesh.quads.is_none() && r.quad_key(id).is_none() {
                continue;
            }
            changed |= match quads_shown(mesh) {
                // The key first, so an object whose flags are as they were costs the hash and no more.
                Some((_, key)) if r.quad_key(id) == Some(key) => false,
                Some((pair, key)) => r.set_quad_flags(&rs.device, &rs.queue, id, Some((key, &flags_of(mesh, &pair)))),
                None => r.set_quad_flags(&rs.device, &rs.queue, id, None),
            };
        }
        if changed {
            self.drawn = None;
        }
    }
}
