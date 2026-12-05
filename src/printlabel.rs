//! Labels on the parts of a print: a number or a name sunk into a flat face (or raised from it) as text geometry from the stroke font
//! (`stroketext.rs`), as big as the face has room for, turned to the way that is biggest and read from outside the face. No window, no card.
//!
//! The room is the face's own: the cap a cut left, as `printkey.rs` rasters it (how far each cell is from the face's edge, and from the pegs and
//! pockets that were already cut into it), so a label never runs over a peg or off the rim. The text is sunk with a boolean, like a pocket.

use glam::{Vec2, Vec3};

use crate::boolean::{self, Op};
use crate::bvh::Bvh;
use crate::connectors::{self, Solid};
use crate::cutparts::{Input, Part};
use crate::printkey::{Face, Raster, cap_faces_in};
use crate::remesh::{Ctl, Stop};
use crate::stroketext;

/// How a label is made. Lengths are in the model's units.
#[derive(Clone, Copy, Debug)]
pub struct LabelOptions {
    /// Raised from the face rather than sunk into it.
    pub raised: bool,
    /// How deep it is sunk, or how high it stands.
    pub depth: f32,
    /// Smaller than this the label is left off (it wouldn't print), and it is never bigger than `max_height`.
    pub min_height: f32,
    pub max_height: f32,
    /// Room kept clear between the letters and the face's edge or a peg.
    pub margin: f32,
    /// The pen is never thinner than this, so small letters still print.
    pub stroke_min: f32,
}

impl LabelOptions {
    /// Sensible sizes for a model whose unit is `mm` millimetres.
    pub fn in_mm(mm: f32, raised: bool, depth_mm: f32) -> LabelOptions {
        LabelOptions { raised, depth: depth_mm / mm, min_height: 2.5 / mm, max_height: 10.0 / mm, margin: 0.8 / mm, stroke_min: 0.5 / mm }
    }
}

/// The pen's width for letters `height` tall: a sixth of the height, or the thinnest the printer manages, up to a third.
fn stroke_for(height: f32, o: &LabelOptions) -> f32 {
    (0.17f32).max(o.stroke_min / height.max(1e-9)).min(0.3)
}

/// Where a label goes on a face and how big: the middle, the way its up runs (an angle in the face's own axes) and its height. The letters turn in
/// steps of fifteen degrees from `upright` (the angle that has them upright in the world), and the biggest wins; among the nearly as big, the
/// one nearest upright does.
pub fn place(raster: &Raster, text: &str, o: &LabelOptions, upright: f32) -> Option<(Vec2, f32, f32)> {
    let probe = stroketext::text(text, 1.0, 0.17)?;
    let aspect = probe.width / probe.height.max(1e-9);
    let mut best: Option<(f32, Vec2, f32, f32)> = None;
    for k in -5..=6 {
        let angle = upright + k as f32 * std::f32::consts::PI / 12.0;
        if let Some((at, h)) = raster.fit_rect(aspect, angle, o.margin, o.min_height, o.max_height) {
            let near = (k as f32 * std::f32::consts::PI / 12.0).cos();
            let score = h * (1.0 + 0.05 * near);
            if best.as_ref().is_none_or(|b| score > b.0 + 1e-6) {
                best = Some((score, at, angle, h));
            }
        }
    }
    best.map(|(_, at, angle, h)| (at, angle, h))
}

/// The solids of a label on a face, its text laid on the face's plane where `place` says: sunk (reaching a little out of the face) or raised
/// (starting a little inside it so it joins). None if there is no room. Also the height the letters came to.
pub fn label_solids(part: &Part, face: &Face, text: &str, o: &LabelOptions) -> Option<(Vec<Solid>, f32)> {
    let raster = Raster::of(part, face);
    // Upright: the way up in the world (y), or on a face that looks along y, towards the front (z), laid on the face.
    let world = if face.normal.y.abs() < 0.9 { Vec3::Y } else { Vec3::Z };
    let down = world - face.normal * world.dot(face.normal);
    let upright = down.dot(face.v).atan2(down.dot(face.u));
    let (at, angle, h) = place(&raster, text, o, upright)?;
    // Behind the face, how much is there? A label is no deeper than a third of it.
    let tree = Bvh::build(&part.pos, &part.tris);
    let origin = face.origin + face.u * at.x + face.v * at.y;
    let room = tree.ray(origin - face.normal * (o.depth * 0.02), -face.normal, f32::MAX, |_| false).map_or(f32::MAX, |hit| hit.t);
    let depth = o.depth.min(room * 0.33).max(o.depth * 0.3);
    let t = stroketext::text(text, h, stroke_for(h, o))?;
    let up = face.u * angle.cos() + face.v * angle.sin();
    let right = up.cross(face.normal);
    let (z0, z1) = if o.raised { (-depth * 0.8, depth) } else { (-depth, depth * 0.5) };
    Some((stroketext::flat_solids(&t, origin, right, up, face.normal, z0, z1), h))
}

fn input_of(p: &Part) -> Input<'_> {
    Input { pos: &p.pos, tris: &p.tris, mask: &p.mask, hidden: &p.hidden, sets: &p.sets }
}

/// Applies a label's solids to a part: subtracted (sunk) or joined (raised).
pub fn apply(part: &Part, solids: Vec<Solid>, raised: bool, ctl: &Ctl) -> Result<Part, Stop> {
    let (cp, ct): Solid = connectors::gather(solids);
    let op = if raised { Op::Join } else { Op::Subtract };
    Ok(boolean::run(&input_of(part), &Input { pos: &cp, tris: &ct, mask: &[], hidden: &[], sets: &[] }, &boolean::Options { op, seam_set: 0 }, ctl)?.part)
}

/// What labelling a part did.
pub struct Labelled {
    pub part: Part,
    /// How tall the letters are, in the model's units.
    pub height: f32,
}

/// Labels `part` on its cut face: the biggest of the caps in face sets `cap_sets` that has room for `text`. None if no face has room.
pub fn label_caps(part: &Part, cap_sets: &[u16], text: &str, o: &LabelOptions, ctl: &Ctl) -> Result<Option<Labelled>, Stop> {
    let faces = cap_faces_in(part, cap_sets);
    for face in faces.iter().take(4) {
        if let Some((solids, height)) = label_solids(part, face, text, o) {
            let part = apply(part, solids, o.raised, ctl)?;
            return Ok(Some(Labelled { part, height }));
        }
    }
    Ok(None)
}

/// Labels the flat underside of a part.
pub fn label_underside(part: &Part, text: &str, o: &LabelOptions, ctl: &Ctl) -> Result<Option<Labelled>, Stop> {
    let Some(face) = crate::printkey::underside(part) else { return Ok(None) };
    // The text on the underside reads from below, with the top of the letters towards the back.
    match label_solids(part, &face, text, o) {
        Some((solids, height)) => Ok(Some(Labelled { part: apply(part, solids, o.raised, ctl)?, height })),
        None => Ok(None),
    }
}

/// The text a part is given: its number, with a prefix, and with how many there are if asked ("3/7").
pub fn part_text(prefix: &str, number: usize, total: usize, of_total: bool) -> String {
    if of_total {
        format!("{prefix}{number}/{total}")
    } else {
        format!("{prefix}{number}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cutparts::{self, Fill, Options, What};
    use crate::printkey::{self, KeyOptions};
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;

    fn closed(tris: &[[u32; 3]]) -> bool {
        let mut dir: HashMap<(u32, u32), u32> = HashMap::new();
        for t in tris {
            for k in 0..3 {
                *dir.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
            }
        }
        dir.iter().all(|(&(a, b), &n)| n == 1 && dir.contains_key(&(b, a)))
    }

    fn volume(p: &Part) -> f32 {
        connectors::volume(&(p.pos.clone(), p.tris.clone()))
    }

    fn split_slab(size: f32) -> cutparts::Output {
        let block = connectors::cuboid(Vec3::splat(-size * 0.5), Vec3::splat(size * 0.5));
        let vol = printkey::plane_volume(Vec3::ZERO, Vec3::Y, 100.0).unwrap();
        let opts = Options { what: What::Split, remove_inside: true, fill: Fill::Even, spread: 1.0, cap_set: 5, visible_only: false, cap_open: false };
        let cancel = AtomicBool::new(false);
        cutparts::run(&Input { pos: &block.0, tris: &block.1, mask: &[], hidden: &[], sets: &[] }, &[vol], &opts, &Ctl { say: &|_| {}, cancel: &cancel }).unwrap()
    }

    #[test]
    fn a_number_is_sunk_into_the_cut_face_clear_of_the_pegs_and_the_part_stays_closed() {
        let out = split_slab(40.0);
        let cancel = AtomicBool::new(false);
        let ctl = Ctl { say: &|_| {}, cancel: &cancel };
        let keyed = printkey::key_split(&out, &KeyOptions { radius: 2.0, length: 5.0, count: 1, ..KeyOptions::default() }, 5, &ctl).unwrap().out;
        let before = volume(&keyed.main);
        let o = LabelOptions::in_mm(1.0, false, 0.6);
        let l = label_caps(&keyed.main, &[5], "12", &o, &ctl).unwrap().expect("room for a label");
        assert!(closed(&l.part.tris));
        let ink = before - volume(&l.part);
        assert!(ink > 2.0 && ink < 40.0, "ink {ink}");
        assert!(l.height >= 2.5 && l.height <= 10.0, "{}", l.height);
        // Raised, it adds instead.
        let up = LabelOptions { raised: true, ..o };
        let r = label_caps(&keyed.main, &[5], "12", &up, &ctl).unwrap().unwrap();
        assert!(closed(&r.part.tris));
        assert!(volume(&r.part) > before + 2.0);
    }

    #[test]
    fn a_face_too_small_for_the_smallest_letters_gets_none() {
        let out = split_slab(3.0);
        let cancel = AtomicBool::new(false);
        let ctl = Ctl { say: &|_| {}, cancel: &cancel };
        let o = LabelOptions::in_mm(1.0, false, 0.5);
        assert!(label_caps(&out.main, &[5], "12", &o, &ctl).unwrap().is_none());
    }
}
