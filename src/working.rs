//! How the brush and the window are set, the part of it that is the work in hand and not a preference: the tool, the radius, each brush's
//! strength and shape, the automasks, symmetry, the paint colour, the layer and the face set in hand, the curve panel's choices and the
//! gizmo's toggles. The scene's undo (`journal.rs`) keeps a copy as it was and as it became for each change, so Undo goes back through the
//! settings in the order they were set, among the strokes and the curve's points.
//!
//! It is a few dozen numbers (the brushes' shapes are shared, not copied, until one changes), so the window gathers one every frame and
//! compares it with the last. Nothing here scales with the mesh.

use std::sync::Arc;

use crate::app::curve::With;
use crate::automask::Auto;
use crate::brush::Tool;
use crate::shape::Shape;
use crate::symmetry::{Axis, Symmetry};

/// What the curve panel chooses besides the curve itself.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct CurveWork {
    pub with: With,
    pub blend: bool,
    pub mirror: bool,
    pub axis: Axis,
    pub through: bool,
    pub lock_radius: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Working {
    /// The object in hand. The layer is its own, so a change of object isn't a change of layer.
    pub object: u64,
    /// The layer strokes land on (none is the base), if the object has layers.
    pub layer: Option<usize>,
    pub tool: Tool,
    pub radius: f32,
    pub world_size: bool,
    pub strengths: [f32; Tool::ALL.len()],
    /// Every brush's falloff, tip, spin, taper and spacing. Shared with the last copy while none has changed.
    pub shapes: Arc<Vec<Shape>>,
    pub auto: Auto,
    pub sym: Symmetry,
    pub paint: [u8; 3],
    /// The face set the Face set brush paints.
    pub set: u16,
    pub lock_plane: bool,
    pub trim: bool,
    pub gizmo: bool,
    pub pose: bool,
    pub curve: CurveWork,
}

impl Default for Working {
    fn default() -> Working {
        Working {
            object: 0,
            layer: None,
            tool: Tool::Draw,
            radius: 0.2,
            world_size: false,
            strengths: [0.5; Tool::ALL.len()],
            shapes: Arc::new(Vec::new()),
            auto: Auto::default(),
            sym: Symmetry::default(),
            paint: [255, 255, 255],
            set: 0,
            lock_plane: false,
            trim: false,
            gizmo: false,
            pose: false,
            curve: CurveWork { with: With::Beside, blend: false, mirror: false, axis: Axis::Y, through: true, lock_radius: true },
        }
    }
}
