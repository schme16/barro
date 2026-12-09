//! A stroke across the mirror plane: what it leaves is as even through x = 0 as away from it, and the same as with Mirror X off.

use super::*;
use crate::colour;
use crate::mesh::SculptMesh;
use crate::surfacepath::{plan, reseat, Point};
use crate::symmetry::Symmetry;

/// What a stroke leaves along the back of a unit sphere.
#[derive(Clone, Copy, PartialEq)]
enum Reads {
    /// How far the clay rose out from the sphere (or sank, for a carving brush).
    Rise,
    /// How far the points moved (for Smooth, on clay with a grain of its own).
    Moved,
    /// How much of the colour is laid.
    Colour,
}

/// A stroke along the back of a unit sphere from x = `from` to `to` (world radius 0.12, strength 0.8), laid as the recipe's surface path lays it (each dab put on
/// the clay as the stroke has left it), with Mirror X on or off. Gives what it left at the middle of the strip (the most of the points within a hair of the line)
/// for each x in `xs`.
fn ridge(tool: Tool, mirror: bool, from: f32, to: f32, xs: &[f32], reads: Reads) -> Vec<f32> {
    let radius = 0.12;
    let mut m = SculptMesh::icosphere(7, 1.0);
    if reads == Reads::Moved {
        for p in m.pos.iter_mut() {
            *p *= 1.0 + 0.03 * (30.0 * p.x).cos() * (30.0 * p.y).sin();
        }
        let mut dirty = Dirty::default();
        dirty.begin(m.pos.len());
        dirty.finish(&mut m);
    }
    let start = m.pos.clone();
    let at = |x: f32| Point { at: Vec3::new(x, 0.0, -(1.0f32 - x * x).sqrt()), normal: None };
    let points: Vec<Point> = (0..=20).map(|i| at(from + (to - from) * i as f32 / 20.0)).collect();
    let p = plan(&m, &Affine3A::IDENTITY, &points, &[], radius * crate::shape::USUAL_GAP, radius, false).unwrap();
    let mut s = Stroke::begin(tool, &m, Before::default());
    s.symmetry(Symmetry { mirror: [mirror, false, false], ..Symmetry::default() }.copies(Affine3A::IDENTITY));
    let mut dirty = Dirty::default();
    dirty.begin(m.pos.len());
    for site in &p.sites {
        let centre = if tool == Tool::Paint { site.centre } else { reseat(&m, site, radius) };
        s.dab(&mut m, Dab { centre, radius, strength: 0.8, invert: false }, &mut dirty);
        dirty.finish(&mut m);
        dirty.begin(m.pos.len());
    }
    let read = |v: usize| match reads {
        Reads::Rise => m.pos[v].length() - start[v].length(),
        Reads::Moved => m.pos[v].distance(start[v]),
        Reads::Colour => colour::amount(m.colour.get(v)) as f32 / 255.0,
    };
    xs.iter().map(|&x| (0..m.pos.len()).filter(|&v| (start[v].x - x).abs() < 0.012 && start[v].y.abs() < 0.015 && start[v].z < 0.0).map(read).fold(f32::MIN, f32::max)).collect()
}

/// The ridge a stroke across the plane leaves with the mirror on against the one it leaves with it off, at each x from -0.4 to 0.4: the two, and the most they
/// differ by as a share of the off ridge's height (its biggest).
fn across(tool: Tool, reads: Reads) -> (Vec<f32>, Vec<f32>, f32) {
    let xs: Vec<f32> = (-10..=10).map(|i| i as f32 * 0.04).collect();
    let (on, off) = (ridge(tool, true, -0.5, 0.5, &xs, reads), ridge(tool, false, -0.5, 0.5, &xs, reads));
    let height = off.iter().fold(0.0f32, |a, h| a.max(h.abs()));
    let worst = on.iter().zip(&off).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max) / height;
    (on, off, worst)
}

fn show(what: &str, on: &[f32], off: &[f32], worst: f32) -> String {
    let row = |v: &[f32]| v.iter().map(|h| format!("{h:+.3}")).collect::<Vec<_>>().join(" ");
    format!("{what}: worst {:.1}% off\n  on  {}\n  off {}", worst * 100.0, row(on), row(off))
}

#[test]
fn an_inflate_stroke_across_the_mirror_plane_leaves_the_ridge_a_stroke_with_no_mirror_does() {
    let (on, off, worst) = across(Tool::Inflate, Reads::Rise);
    assert!(off.iter().all(|&h| h > 0.06), "{}", show("the ridge with the mirror off", &on, &off, worst));
    // Over the stretch the stroke and its mirror image share it was laid twice (twice the height away from the plane, a third of it at the plane).
    assert!(worst < 0.12, "{}", show("Inflate", &on, &off, worst));
}

#[test]
fn a_draw_stroke_across_the_mirror_plane_leaves_the_ridge_a_stroke_with_no_mirror_does() {
    let (on, off, worst) = across(Tool::Draw, Reads::Rise);
    assert!(off.iter().all(|&h| h > 0.06), "{}", show("the ridge with the mirror off", &on, &off, worst));
    assert!(worst < 0.1, "{}", show("Draw", &on, &off, worst));
}

#[test]
fn a_crease_stroke_across_the_mirror_plane_digs_the_groove_a_stroke_with_no_mirror_does() {
    let (on, off, worst) = across(Tool::Crease, Reads::Rise);
    assert!(off.iter().all(|&h| h < -0.04), "{}", show("the groove with the mirror off", &on, &off, worst));
    assert!(worst < 0.15, "{}", show("Crease", &on, &off, worst));
}

#[test]
fn clay_and_clay_buildup_strokes_across_the_mirror_plane_were_even_already_and_stay_so() {
    for tool in [Tool::Clay, Tool::ClayBuildup] {
        let (on, off, worst) = across(tool, Reads::Rise);
        assert!(off.iter().all(|&h| h > 0.02), "{}", show("the strip with the mirror off", &on, &off, worst));
        assert!(worst < 0.04, "{tool:?} {}", show("", &on, &off, worst));
    }
}

#[test]
fn a_paint_stroke_across_the_mirror_plane_lays_the_colour_a_stroke_with_no_mirror_does() {
    let (on, off, worst) = across(Tool::Paint, Reads::Colour);
    assert!(off.iter().all(|&h| h > 0.3), "{}", show("the colour with the mirror off", &on, &off, worst));
    assert!(worst < 0.03, "{}", show("Paint", &on, &off, worst));
}

#[test]
fn a_smooth_stroke_across_the_mirror_plane_takes_the_same_off_the_grain_as_one_with_no_mirror() {
    let (on, off, worst) = across(Tool::Smooth, Reads::Moved);
    assert!(off.iter().all(|&h| h > 0.0003), "{}", show("what Smooth moved with the mirror off", &on, &off, worst));
    assert!(worst < 0.15, "{}", show("Smooth", &on, &off, worst));
}

#[test]
fn a_stroke_on_one_side_of_the_plane_is_still_mirrored_and_a_dab_on_it_is_laid_once() {
    let xs: Vec<f32> = (-8..=8).map(|i| i as f32 * 0.05).collect();
    for tool in [Tool::Inflate, Tool::Draw, Tool::Crease] {
        let on = ridge(tool, true, -0.5, -0.1, &xs, Reads::Rise);
        let off = ridge(tool, false, -0.5, -0.1, &xs, Reads::Rise);
        let height = off.iter().fold(0.0f32, |a, h| a.max(h.abs()));
        let n = xs.len();
        for i in 0..n {
            // The side it was drawn on is as it is with no mirror; the other is its mirror image.
            if xs[i] < -0.15 {
                assert!((on[i] - off[i]).abs() < height * 0.05, "{tool:?} at {}: {} against {}", xs[i], on[i], off[i]);
            }
            assert!((on[i] - on[n - 1 - i]).abs() < height * 0.05, "{tool:?}: {} at {} and {} at {}", on[i], xs[i], on[n - 1 - i], xs[n - 1 - i]);
        }
        assert!(on[n / 2 + 4].abs() > height * 0.5, "{tool:?} left the far side bare");
    }
    // A stroke that begins on the plane and goes off it is the same two ways, and no higher where it began than where it went on.
    let on = ridge(Tool::Draw, true, 0.0, 0.5, &xs, Reads::Rise);
    let off = ridge(Tool::Draw, false, 0.0, 0.5, &xs, Reads::Rise);
    let peak = off.iter().fold(0.0f32, |a, h| a.max(*h));
    assert!(on.iter().all(|&h| h < peak * 1.1), "a stroke from the plane came out higher than with no mirror: {on:?}");
    assert!((on[8] - off[8]).abs() < peak * 0.1, "{} against {} at the plane", on[8], off[8]);
}
