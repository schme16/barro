//! Tests for stitches, seams and fabric folds: the tips made for them, a tip laid at a spacing, and the Seam brush (no card or window).

use egui::Pos2;
use glam::Vec3;

use crate::brush::{Before, Dab, Dirty, Stroke, Tool};
use crate::mesh::SculptMesh;
use crate::shape::{Falloff, Shape, Spin, Tip, TipId, USUAL_GAP, WIDEST_GAP};
use crate::strokepath::{Spot, Walker};
use crate::tips::{generated, suggested_gap};

fn tip(slug: &'static str) -> Tip {
    Tip::load(TipId::Gen(slug)).unwrap()
}

#[test]
fn a_running_stitch_is_a_short_thread_that_peaks_in_the_middle_and_is_nothing_at_its_rim() {
    let g = generated("runstitch").unwrap().stamp();
    assert!(g.sample(0.0, 0.0) > 0.97, "{}", g.sample(0.0, 0.0));
    // Along its length it keeps its height to the ends and then stops; across, it is as narrow as a thread.
    assert!(g.sample(0.4, 0.0) > 0.9);
    assert!(g.sample(0.75, 0.0) < 0.02);
    assert!(g.sample(0.0, 0.3) < 0.02);
    for t in [-1.0f32, -0.98, 0.98, 1.0] {
        assert!(g.sample(t, 0.0) < 0.01 && g.sample(0.0, t) < 0.01, "rim at {t}");
    }
}

#[test]
fn a_cross_stitch_is_two_threads_that_cross_in_the_middle() {
    let g = generated("crossstitch").unwrap().stamp();
    assert!(g.sample(0.0, 0.0) > 0.97);
    for (x, y) in [(0.3, 0.3), (-0.3, -0.3), (0.3, -0.3), (-0.3, 0.3)] {
        assert!(g.sample(x, y) > 0.9, "arm at {x} {y} is {}", g.sample(x, y));
    }
    // Between the arms nothing stands.
    assert!(g.sample(0.4, 0.0) < 0.05 && g.sample(0.0, 0.4) < 0.05);
    assert!(g.sample(0.97, 0.97) < 0.01);
}

#[test]
fn a_blanket_stitch_has_a_leg_and_the_loop_that_joins_it_to_the_next() {
    let g = generated("blanketstitch").unwrap().stamp();
    // The leg, and where it meets the loop.
    assert!(g.sample(0.0, 0.0) > 0.95 && g.sample(0.0, 0.55) > 0.97, "{} {}", g.sample(0.0, 0.0), g.sample(0.0, 0.55));
    // The loop runs out to both ends and fades there, so the row's loops meet.
    assert!(g.sample(0.6, 0.55) > 0.95 && g.sample(-0.6, 0.55) > 0.95);
    assert!(g.sample(0.99, 0.55) < 0.02);
    // The other side of the leg is bare.
    assert!(g.sample(0.5, -0.4) < 0.02);
    // Laid at its own gap, the loops run on at full height where two meet.
    let gap = suggested_gap(&TipId::Gen("blanketstitch"));
    let join = gap * 0.5;
    assert!((g.sample(join, 0.55) + g.sample(join - gap, 0.55) - 1.0).abs() < 0.08, "{}", g.sample(join, 0.55) + g.sample(join - gap, 0.55));
}

#[test]
fn a_seam_tip_has_a_puffed_lip_either_side_and_a_bare_channel_between() {
    let g = generated("seam").unwrap().stamp();
    for side in [-1.0f32, 1.0] {
        assert!(g.sample(0.0, 0.58 * side) > 0.97, "lip at {side}");
        assert!(g.sample(0.0, 0.3 * side) > 0.05 && g.sample(0.0, 0.3 * side) < 0.5 * g.sample(0.0, 0.58 * side), "the lip is round");
        assert!(g.sample(0.0, 0.97 * side) < 0.01);
    }
    assert!(g.sample(0.0, 0.0) < 0.02, "the channel is left alone");
    assert!((g.sample(0.3, 0.58) - g.sample(0.3, -0.58)).abs() < 1e-3, "the two lips match");
    assert!(g.sample(0.99, 0.58) < 0.02, "and the lips end at the rim");
}

#[test]
fn the_fold_tips_peak_where_they_should() {
    // Pleats rise gently to a crease and drop away sharply (the gentle side is the longer).
    let pleats = generated("pleats").unwrap().stamp();
    assert!(pleats.sample(0.0, 0.2) > 0.9, "{}", pleats.sample(0.0, 0.2));
    assert!(pleats.sample(0.0, 0.2) - pleats.sample(0.0, 0.3) > 0.85, "the drop is sharp");
    assert!(pleats.sample(0.0, -0.1) > 0.3 && pleats.sample(0.0, -0.1) < 0.6, "the rise is gentle");
    // Gathers are tight and low at their seam on the left and fan out to full ridges.
    let gathers = generated("gathers").unwrap().stamp();
    let at_seam = (0..40).map(|i| gathers.sample(-0.8, -0.6 + 1.2 * i as f32 / 39.0)).fold(0.0f32, f32::max);
    assert!(gathers.sample(0.0, 0.0) > 0.95 && at_seam < 0.35, "{} then {at_seam}", gathers.sample(0.0, 0.0));
    // Folds run along the stroke and are full height in the middle, and nothing at the rim.
    let folds = generated("folds").unwrap().stamp();
    assert!(folds.sample(0.0, 0.0) > 0.95 && folds.sample(0.0, 0.3) < 0.5, "{} {}", folds.sample(0.0, 0.0), folds.sample(0.0, 0.3));
    for t in [0.99f32, -0.99] {
        assert!(folds.sample(t, 0.0) < 0.02 && pleats.sample(0.0, t) < 0.02 && gathers.sample(t, 0.0) < 0.02);
    }
}

#[test]
fn the_stitches_are_found_in_the_fabric_group_by_what_they_are_called() {
    let lib = crate::tips::Library::in_dir(None);
    for (q, want) in [("running", "Running stitch"), ("cross", "Cross stitch"), ("blanket", "Blanket stitch"), ("puffed", "Seam"), ("pleats", "Pleats"), ("ruffle", "Gathers"), ("drape", "Folds")] {
        let found: Vec<&str> = lib.shown(crate::tips::Kind::Tip, Some(crate::tips::Category::Fabric), false, q).iter().map(|e| e.name.as_str()).collect();
        assert!(found.contains(&want), "{q:?} found {found:?}, not {want}");
    }
    assert_eq!(suggested_gap(&TipId::Gen("runstitch")), 2.0);
    assert_eq!(suggested_gap(&TipId::Gen("pleats")), 0.0, "a tip that is laid as a line has no gap of its own");
}

// ---- Spacing ----

#[test]
fn a_brush_without_a_spacing_lays_its_dabs_the_usual_distance_apart_and_a_wide_one_presses_harder() {
    let mut s = Shape::default();
    assert_eq!((s.gap(), s.gain()), (USUAL_GAP, 1.0));
    s.spacing = 0.05;
    assert_eq!(s.gap(), USUAL_GAP, "a gap tighter than the usual is the usual");
    s.spacing = 2.0;
    assert_eq!(s.gap(), 2.0);
    assert!(s.gain() > 3.0 && s.gain() < 3.5, "{}", s.gain());
    s.spacing = 100.0;
    assert_eq!(s.gap(), WIDEST_GAP, "and it goes no wider than the widest");
    s.spacing = f32::NAN;
    assert_eq!(s.gap(), USUAL_GAP);
}

fn spot(x: f32, y: f32) -> Spot {
    Spot { at: Pos2::new(x, y), pressure: 1.0, size: 1.0, tilt: [0.0, 0.0] }
}

#[test]
fn the_walker_lays_a_mark_every_spacing_along_a_path_with_corners_across_frames() {
    // A 40 px ring (so a gap of 2 radii is 80 px), the pen going right 300 px in three frames and then down: the marks keep 80 px between them round the bend.
    let spacing = 40.0 * 2.0;
    let mut w = Walker::new(spot(0.0, 0.0));
    let mut out = Vec::new();
    w.walk(&[spot(100.0, 0.0), spot(200.0, 0.0)], spacing, 40.0, 48, &mut out);
    w.walk(&[spot(300.0, 0.0), spot(300.0, 90.0)], spacing, 40.0, 48, &mut out);
    let pts: Vec<Pos2> = out.iter().map(|(s, _)| s.at).collect();
    assert_eq!(pts.len(), 4, "{pts:?}");
    assert!(out.iter().all(|(_, boost)| *boost == 1.0), "no frame was busy");
    for (p, want) in pts.iter().zip([(80.0, 0.0), (160.0, 0.0), (240.0, 0.0), (300.0, 20.0)]) {
        assert!((p.x - want.0).abs() < 1e-3 && (p.y - want.1).abs() < 1e-3, "{p:?} is not at {want:?}");
    }
}

// ---- Stitches along a stroke on a flat sheet ----

/// A flat sheet in the XZ plane, `w` by `d`, with points `e` apart; the clay faces +Y.
fn sheet(w: f32, d: f32, e: f32) -> SculptMesh {
    let (pos, tris) = crate::primitives::plane(w, d, e);
    SculptMesh::new(pos, tris)
}

/// A Draw stroke of `tip` over `m` along `dir` from `from`: a dab every `gap` radii of `r`, `count` of them, strength as the app gives it (`Shape::gain`).
fn laid(m: &mut SculptMesh, shape: Shape, tool: Tool, from: Vec3, dir: Vec3, r: f32, count: usize, strength: f32, invert: bool) {
    let mut s = Stroke::begin(tool, m, Before::default());
    let gain = shape.gain();
    let gap = shape.gap();
    s.shaped(shape, Vec3::X);
    let mut d = Dirty::default();
    d.begin(m.pos.len());
    for i in 0..count {
        let centre = from + dir * (gap * r * i as f32);
        let strength = if tool == Tool::Draw { strength * gain } else { strength };
        s.dab(m, Dab { centre, radius: r, strength, invert }, &mut d);
        d.finish(m);
        d.begin(m.pos.len());
    }
}

/// The height of the sheet along the line z = 0 (x, y), in order of x.
fn along_x(m: &SculptMesh) -> Vec<(f32, f32)> {
    let mut v: Vec<(f32, f32)> = m.pos.iter().filter(|p| p.z.abs() < 1e-4).map(|p| (p.x, p.y)).collect();
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    v
}

/// The runs of the line that stand above `level`, as (the middle, the highest).
fn bumps(line: &[(f32, f32)], level: f32) -> Vec<(f32, f32)> {
    let mut out = Vec::new();
    let mut run: Vec<(f32, f32)> = Vec::new();
    for &(x, y) in line.iter().chain(std::iter::once(&(f32::MAX, 0.0))) {
        if y > level {
            run.push((x, y));
        } else if !run.is_empty() {
            let top = run.iter().map(|p| p.1).fold(0.0, f32::max);
            out.push((run.iter().map(|p| p.0).sum::<f32>() / run.len() as f32, top));
            run.clear();
        }
    }
    out
}

fn stitching(slug: &'static str, spacing: f32) -> Shape {
    Shape { falloff: Falloff::default(), tip: Some(tip(slug)), spin: Spin::Stroke, spacing, taper: 0.0, dig: false, round: 0.0, rough: 0.0, edge: 0.0 }
}

#[test]
fn stitches_laid_along_a_straight_stroke_come_out_as_separate_bumps_one_spacing_apart() {
    let (r, gap, n) = (0.1, 2.0, 11);
    let mut m = sheet(2.9, 0.4, 0.008);
    let start = m.pos.clone();
    laid(&mut m, stitching("runstitch", gap), Tool::Draw, Vec3::new(-1.0, 0.0, 0.0), Vec3::X, r, n, 0.5, false);
    let line = along_x(&m);
    let top = line.iter().map(|p| p.1).fold(0.0, f32::max);
    assert!(top > 0.01 && top < 0.1, "a stitch stands {top} tall on a ring of {r}");
    let found = bumps(&line, top * 0.5);
    eprintln!("{} stitches, the first at {:?}, tops {:?}", found.len(), found.first(), found.iter().map(|b| b.1).collect::<Vec<_>>());
    assert_eq!(found.len(), n, "one bump to a dab: {found:?}");
    for (k, &(x, h)) in found.iter().enumerate() {
        let want = -1.0 + gap * r * k as f32;
        assert!((x - want).abs() < 0.012, "stitch {k} is at {x}, not {want}");
        assert!(h > top * 0.8, "stitch {k} stands only {h} against {top}");
        if k > 0 {
            assert!((x - found[k - 1].0 - gap * r).abs() < 0.012, "{x} after {}", found[k - 1].0);
        }
    }
    // Between two stitches the sheet lies as it was.
    let between = line.iter().filter(|p| ((p.0 + 1.0) / (gap * r) + 0.5).fract() < 0.02 || ((p.0 + 1.0) / (gap * r) + 0.5).fract() > 0.98).filter(|p| p.0 > -0.9 && p.0 < 0.9).map(|p| p.1.abs()).fold(0.0, f32::max);
    assert!(between < top * 0.05, "{between} between stitches against {top}");
    // The clay moved only upwards or sideways by a hair: the stitches are bumps, not a shift of the sheet.
    assert!(m.pos.iter().zip(&start).all(|(a, b)| a.y >= -1e-4 && (a.x - b.x).abs() < 1e-4));
}

#[test]
fn the_same_stroke_with_no_spacing_is_one_unbroken_line() {
    let (r, n) = (0.1, 11);
    let mut m = sheet(2.9, 0.4, 0.008);
    // The same distance covered at the usual gap.
    let usual = stitching("runstitch", 0.0);
    laid(&mut m, usual, Tool::Draw, Vec3::new(-1.0, 0.0, 0.0), Vec3::X, r, ((n - 1) as f32 * 2.0 / USUAL_GAP) as usize + 1, 0.5, false);
    let line = along_x(&m);
    let top = line.iter().map(|p| p.1).fold(0.0, f32::max);
    let found = bumps(&line, top * 0.5);
    assert_eq!(found.len(), 1, "one long line: {found:?}");
}

#[test]
fn each_stitch_is_turned_to_follow_the_stroke() {
    // Along a slanting line the stitches lie along it, not square to the view; a stitch kept square to the view (Spin::View) stays across the sheet's X.
    let (r, gap) = (0.1, 2.0);
    let dir = Vec3::new(0.6, 0.0, 0.8);
    let axis = |spin: Spin| {
        let mut m = sheet(2.4, 2.4, 0.01);
        let shape = Shape { spin, ..stitching("runstitch", gap) };
        laid(&mut m, shape, Tool::Draw, dir * -0.8, dir, r, 8, 0.5, false);
        // The fifth stitch's long way: from the spread of what it raised.
        let centre = dir * (-0.8 + gap * r * 4.0);
        let raised: Vec<(Vec3, f32)> = m.pos.iter().filter(|p| p.y > 0.003 && (**p - centre).length() < 0.09).map(|p| (*p - centre, p.y)).collect();
        assert!(raised.len() > 20, "{} points up", raised.len());
        let (mut sxx, mut sxz, mut szz, mut sw) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        for (o, h) in &raised {
            sxx += h * o.x * o.x;
            sxz += h * o.x * o.z;
            szz += h * o.z * o.z;
            sw += h;
        }
        let (sxx, sxz, szz) = (sxx / sw, sxz / sw, szz / sw);
        let angle = 0.5 * (2.0 * sxz).atan2(sxx - szz);
        Vec3::new(angle.cos(), 0.0, angle.sin())
    };
    let followed = axis(Spin::Stroke);
    assert!(followed.dot(dir).abs() > 0.95, "lies {followed:?} on a stroke going {dir:?}");
    let square = axis(Spin::View);
    assert!(square.dot(Vec3::X).abs() > 0.95 && square.dot(dir).abs() < 0.8, "square to the view lies {square:?}");
}

#[test]
fn cross_and_blanket_stitches_also_lay_a_row_of_their_own() {
    for (slug, gap) in [("crossstitch", 1.6), ("blanketstitch", 1.8)] {
        assert_eq!(suggested_gap(&TipId::Gen(slug)), gap);
        let (r, n) = (0.1, 9);
        let mut m = sheet(2.4, 0.5, 0.008);
        laid(&mut m, stitching(slug, gap), Tool::Draw, Vec3::new(-0.8, 0.0, 0.0), Vec3::X, r, n, 0.5, false);
        let top = m.pos.iter().map(|p| p.y).fold(0.0, f32::max);
        assert!(top > 0.01, "{slug}: {top}");
        // The raised clay sits at the dabs (one cluster to each) for the cross; for the blanket stitch the loops join, so it is one run along the edge.
        let near = m.pos.iter().filter(|p| p.y > top * 0.4).count();
        assert!(near > 40, "{slug}: only {near} points up");
    }
}

// ---- The Seam brush ----

#[test]
fn a_seam_stroke_leaves_a_groove_lower_than_the_sheet_with_a_raised_lip_either_side() {
    let r = 0.1;
    let mut m = sheet(1.6, 0.5, 0.008);
    let mut s = Stroke::begin(Tool::Seam, &m, Before::default());
    let mut d = Dirty::default();
    d.begin(m.pos.len());
    // Dabs the usual 0.15 radii apart along the middle line.
    for i in 0..40 {
        let x = -0.4 + 0.8 * i as f32 / 39.0;
        s.dab(&mut m, Dab { centre: Vec3::new(x, 0.0, 0.0), radius: r, strength: 0.5, invert: false }, &mut d);
        d.finish(&mut m);
        d.begin(m.pos.len());
    }
    // Across the seam at its middle (x near 0): the height at each distance from the line.
    let across: Vec<(f32, f32)> = m.pos.iter().filter(|p| p.x.abs() < 0.004).map(|p| (p.z, p.y)).collect();
    let high = |side: f32| across.iter().filter(|p| p.0 * side > 0.0).map(|p| p.1).fold(f32::MIN, f32::max);
    let groove = across.iter().map(|p| p.1).fold(f32::MAX, f32::min);
    let middle = across.iter().filter(|p| p.0.abs() < 0.004).map(|p| p.1).fold(f32::MAX, f32::min);
    eprintln!("groove {groove:.4}, middle {middle:.4}, lips {:.4} and {:.4}", high(-1.0), high(1.0));
    assert!(groove < -0.004 && middle < -0.004, "the groove is below the sheet: {groove}");
    assert!(high(-1.0) > 0.002 && high(1.0) > 0.002, "a lip either side: {} {}", high(-1.0), high(1.0));
    assert!((high(-1.0) - high(1.0)).abs() < 0.002, "and they match");
    // The lips stand off the line, on both sides of it, and the sheet is as it was beyond the seam's width.
    let lip_at = |side: f32| across.iter().filter(|p| p.0 * side > 0.0 && p.1 > high(side) * 0.9).map(|p| p.0.abs()).fold(0.0, f32::max);
    assert!(lip_at(-1.0) > 0.02 && lip_at(1.0) > 0.02 && lip_at(1.0) < r * 0.8, "lips at {} and {}", lip_at(-1.0), lip_at(1.0));
    assert!(across.iter().filter(|p| p.0.abs() > r * 1.05).all(|p| p.1.abs() < 1e-4), "nothing moved beyond the seam's width");
}

#[test]
fn an_inverted_seam_is_a_piped_ridge_with_a_dip_either_side_and_it_undoes() {
    let r = 0.1;
    let mut m = sheet(1.6, 0.5, 0.008);
    let start = m.pos.clone();
    let mut s = Stroke::begin(Tool::Seam, &m, Before::default());
    let mut d = Dirty::default();
    d.begin(m.pos.len());
    for i in 0..40 {
        let x = -0.4 + 0.8 * i as f32 / 39.0;
        s.dab(&mut m, Dab { centre: Vec3::new(x, 0.0, 0.0), radius: r, strength: 0.5, invert: true }, &mut d);
        d.finish(&mut m);
        d.begin(m.pos.len());
    }
    let across: Vec<(f32, f32)> = m.pos.iter().filter(|p| p.x.abs() < 0.004).map(|p| (p.z, p.y)).collect();
    let middle = across.iter().filter(|p| p.0.abs() < 0.004).map(|p| p.1).fold(f32::MIN, f32::max);
    let dip = across.iter().filter(|p| p.0.abs() > 0.02).map(|p| p.1).fold(f32::MAX, f32::min);
    assert!(middle > 0.004 && dip < -0.002, "ridge {middle}, dip {dip}");
    // Undone, the sheet is flat again.
    let mut step = crate::brush::Step::of(&mut s.before, None, &m);
    let mut dirty = Dirty::default();
    dirty.begin(m.pos.len());
    step.swap(&mut m, &mut dirty);
    dirty.finish(&mut m);
    assert_eq!(m.pos, start);
}

#[test]
fn the_seam_is_a_brush_of_the_carve_group_with_no_falloff_or_tip_of_its_own() {
    assert!(Tool::ALL.contains(&Tool::Seam));
    assert_eq!(Tool::parse("seam"), Some(Tool::Seam));
    assert_eq!(Tool::Seam.group(), crate::toolpanel::Group::Carve);
    assert!(!Tool::Seam.takes_falloff() && !Tool::Seam.takes_tip());
    assert!(Tool::Seam.tip().contains("seam"));
}
