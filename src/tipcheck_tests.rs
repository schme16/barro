//! Real strokes of the fabric tips on a CPU mesh, to see what they leave (no card or window): the images in `target/tips-check/` (`cargo test --release tips_check -- --ignored`) and the checks on what a seam, folds and pleats do along a stroke.

use glam::Vec3;

use crate::brush::{Before, Dab, Dirty, Stroke, Tool};
use crate::mesh::SculptMesh;
use crate::shape::{Falloff, Shape, Spin, Tip, TipId};

fn shape_of(slug: &'static str) -> Shape {
    Shape { falloff: Falloff::default(), tip: Some(Tip::load(TipId::Gen(slug)).unwrap()), spin: Spin::Stroke, spacing: 0.0, taper: 0.0, dig: false, round: 0.0, rough: 0.0, edge: 0.0 }
}

/// Points along `path` (a polyline), `step` apart.
fn resample(path: &[Vec3], step: f32) -> Vec<Vec3> {
    let mut out = vec![path[0]];
    let mut owed = step;
    for w in path.windows(2) {
        let (a, b) = (w[0], w[1]);
        let len = a.distance(b);
        let mut at = owed;
        while at <= len {
            out.push(a.lerp(b, at / len));
            at += step;
        }
        owed = at - len;
    }
    out
}

/// One Draw stroke of the tip along `centres`, a dab at each, as the app lays them (the gap is the shape's, the strength is given the shape's gain).
fn stroke(m: &mut SculptMesh, shape: &Shape, centres: &[Vec3], r: f32, strength: f32) {
    let mut s = Stroke::begin(Tool::Draw, m, Before::default());
    let gain = shape.gain();
    s.shaped(shape.clone(), Vec3::X);
    let mut d = Dirty::default();
    d.begin(m.pos.len());
    for &centre in centres {
        s.dab(m, Dab { centre, radius: r, strength: strength * gain, invert: false }, &mut d);
        d.finish(m);
        d.begin(m.pos.len());
    }
}

/// Points of a stroke bent over a ball's top: an arc of `len` long that turns `turn` radians in all (0 is straight), put on the ball of radius 1.
fn bent_path(len: f32, turn: f32) -> Vec<Vec3> {
    (0..=400)
        .map(|i| {
            let s = -0.5 + i as f32 / 400.0;
            let (x, z) = if turn.abs() < 1e-4 {
                (s * len, 0.0)
            } else {
                let rad = len / turn;
                let a = s * turn;
                (rad * a.sin(), rad * (1.0 - a.cos()) - rad * (1.0 - (turn * 0.5).cos()) * 0.5)
            };
            Vec3::new(x, (1.0 - x * x - z * z).max(0.0).sqrt(), z)
        })
        .collect()
}

/// The same bend as a hand makes it: the arc's points every `every` along it, each a little off its place by a fixed pseudo-random amount up to `wobble` (a mouse sends a few points a frame and the path between them is straight).
fn rough_path(path: &[Vec3], every: f32, wobble: f32) -> Vec<Vec3> {
    let pts = resample(path, every);
    let mut seed = 12345u32;
    let mut rnd = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
    };
    pts.iter().map(|p| { let q = *p + Vec3::new(rnd(), 0.0, rnd()) * (2.0 * wobble); Vec3::new(q.x, (1.0 - q.x * q.x - q.z * q.z).max(0.0).sqrt(), q.z) }).collect()
}

// ---- Pictures ----

const LIGHT: Vec3 = Vec3::new(-0.45, 0.75, 0.5);

/// The ball's top seen from above (x to the right, z down) over `-half..half` in both, `px` points across: shaded from the side as how the relief differs from the bare ball, and as a height map (the grey of the bare ball in the middle, brighter up, in `span`).
fn render(m: &SculptMesh, half: f32, px: usize, span: f32) -> (Vec<u8>, Vec<u8>) {
    let mut nrm = vec![Vec3::ZERO; m.pos.len()];
    for t in m.tris.iter() {
        let (a, b, c) = (m.pos[t[0] as usize], m.pos[t[1] as usize], m.pos[t[2] as usize]);
        let n = (b - a).cross(c - a);
        for &v in t {
            nrm[v as usize] += n;
        }
    }
    let light = LIGHT.normalize();
    let mut top = vec![f32::MIN; px * px];
    let mut shade = vec![0.5f32; px * px];
    let mut high = vec![0.0f32; px * px];
    let to_px = |p: Vec3| ((p.x + half) / (2.0 * half) * px as f32, (p.z + half) / (2.0 * half) * px as f32);
    for t in m.tris.iter() {
        let v = [t[0] as usize, t[1] as usize, t[2] as usize];
        if v.iter().any(|&i| m.pos[i].y < 0.3) {
            continue;
        }
        let q: Vec<(f32, f32)> = v.iter().map(|&i| to_px(m.pos[i])).collect();
        let (x0, x1) = (q.iter().map(|p| p.0).fold(f32::MAX, f32::min).floor().max(0.0), q.iter().map(|p| p.0).fold(f32::MIN, f32::max).ceil().min(px as f32 - 1.0));
        let (y0, y1) = (q.iter().map(|p| p.1).fold(f32::MAX, f32::min).floor().max(0.0), q.iter().map(|p| p.1).fold(f32::MIN, f32::max).ceil().min(px as f32 - 1.0));
        let area = (q[1].0 - q[0].0) * (q[2].1 - q[0].1) - (q[2].0 - q[0].0) * (q[1].1 - q[0].1);
        if area.abs() < 1e-9 {
            continue;
        }
        for y in y0 as usize..=y1 as usize {
            for x in x0 as usize..=x1 as usize {
                let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
                let w1 = ((cx - q[0].0) * (q[2].1 - q[0].1) - (q[2].0 - q[0].0) * (cy - q[0].1)) / area;
                let w2 = ((q[1].0 - q[0].0) * (cy - q[0].1) - (cx - q[0].0) * (q[1].1 - q[0].1)) / area;
                let w0 = 1.0 - w1 - w2;
                if w0 < -1e-4 || w1 < -1e-4 || w2 < -1e-4 {
                    continue;
                }
                let p = m.pos[v[0]] * w0 + m.pos[v[1]] * w1 + m.pos[v[2]] * w2;
                if p.y <= top[y * px + x] {
                    continue;
                }
                top[y * px + x] = p.y;
                let n = (nrm[v[0]].normalize_or_zero() * w0 + nrm[v[1]].normalize_or_zero() * w1 + nrm[v[2]].normalize_or_zero() * w2).normalize_or_zero();
                let bare = p.normalize();
                shade[y * px + x] = 0.55 + 1.4 * (light.dot(n) - light.dot(bare));
                high[y * px + x] = 0.5 + 0.5 * (p.length() - 1.0) / span;
            }
        }
    }
    let grey = |v: &[f32]| v.iter().map(|g| (g.clamp(0.0, 1.0) * 255.0) as u8).collect::<Vec<u8>>();
    (grey(&shade), grey(&high))
}

fn write_png(path: &std::path::Path, w: usize, h: usize, grey: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(path).unwrap()), w as u32, h as u32);
    enc.set_color(png::ColorType::Grayscale);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(grey).unwrap();
}

/// Images of each fabric tip after one pass and after three along the same bend: left to right, one pass shaded and as a height map, three passes shaded and as a height map.
fn sheet(slug: &'static str, label: &str, r: f32, strength: f32, level: u32) {
    let shape = shape_of(slug);
    let arc = bent_path(0.8, 1.6);
    let hand = std::env::var("TIPS_CHECK_HAND").is_ok();
    let centres = if hand { resample(&rough_path(&arc, 1.5 * r, 0.12 * r), shape.gap() * r) } else { resample(&arc, shape.gap() * r) };
    let (px, half, span) = (420usize, 0.55f32, r * 0.6);
    let mut m = SculptMesh::icosphere(level, 1.0);
    let mut panels: Vec<Vec<u8>> = Vec::new();
    for pass in 1..=3 {
        stroke(&mut m, &shape, &centres, r, strength);
        if pass == 1 || pass == 3 {
            let (shade, high) = render(&m, half, px, span);
            panels.push(shade);
            panels.push(high);
        }
    }
    let mut out = vec![0u8; px * 4 * px];
    for (k, p) in panels.iter().enumerate() {
        for y in 0..px {
            out[y * px * 4 + k * px..y * px * 4 + (k + 1) * px].copy_from_slice(&p[y * px..(y + 1) * px]);
        }
    }
    write_png(&std::path::Path::new("target/tips-check").join(format!("{label}-{slug}.png")), px * 4, px, &out);
}

#[test]
#[ignore]
fn tips_check_fabric_strokes_to_images() {
    let label = std::env::var("TIPS_CHECK_LABEL").unwrap_or_else(|_| "now".to_string());
    let level: u32 = std::env::var("TIPS_CHECK_LEVEL").ok().and_then(|v| v.parse().ok()).unwrap_or(7);
    let r: f32 = std::env::var("TIPS_CHECK_R").ok().and_then(|v| v.parse().ok()).unwrap_or(0.1);
    for slug in ["seam", "folds", "pleats", "runstitch"] {
        sheet(slug, &label, r, 0.2, level);
    }
}

// ---- Checks on a flat sheet ----

/// A sheet in the XZ plane facing +Y with its height read anywhere (bilinear) from the points, which keep their places on it as a Draw stroke only lifts them.
struct Sheet {
    m: SculptMesh,
    xs: Vec<f32>,
    zs: Vec<f32>,
    at: Vec<usize>,
}

impl Sheet {
    fn new(w: f32, d: f32, e: f32) -> Sheet {
        let (pos, tris) = crate::primitives::plane(w, d, e);
        let m = SculptMesh::new(pos, tris);
        let uniq = |mut v: Vec<f32>| {
            v.sort_by(f32::total_cmp);
            v.dedup_by(|a, b| (*a - *b).abs() < 1e-5);
            v
        };
        let xs = uniq(m.pos.iter().map(|p| p.x).collect());
        let zs = uniq(m.pos.iter().map(|p| p.z).collect());
        let near = |v: &[f32], q: f32| v.partition_point(|&a| a < q - 1e-5);
        let mut at = vec![usize::MAX; xs.len() * zs.len()];
        for (k, p) in m.pos.iter().enumerate() {
            at[near(&xs, p.x) * zs.len() + near(&zs, p.z)] = k;
        }
        Sheet { m, xs, zs, at }
    }

    /// The height at `(x, z)`.
    fn height(&self, x: f32, z: f32) -> f32 {
        let (x, z) = (x.clamp(self.xs[0], *self.xs.last().unwrap()), z.clamp(self.zs[0], *self.zs.last().unwrap()));
        let (i, k) = (self.xs.partition_point(|&a| a <= x).clamp(1, self.xs.len() - 1) - 1, self.zs.partition_point(|&a| a <= z).clamp(1, self.zs.len() - 1) - 1);
        let (fx, fz) = ((x - self.xs[i]) / (self.xs[i + 1] - self.xs[i]), (z - self.zs[k]) / (self.zs[k + 1] - self.zs[k]));
        let h = |i: usize, k: usize| self.m.pos[self.at[i * self.zs.len() + k]].y;
        let (a, b) = (h(i, k) + (h(i + 1, k) - h(i, k)) * fx, h(i, k + 1) + (h(i + 1, k + 1) - h(i, k + 1)) * fx);
        a + (b - a) * fz
    }

    /// The height across the stroke at `x`, from `-reach` to `reach` either side of z = 0, `n` samples.
    fn across(&self, x: f32, reach: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| self.height(x, -reach + 2.0 * reach * i as f32 / (n - 1) as f32)).collect()
    }
}

const R: f32 = 0.1;

/// A sheet with `passes` strokes of `slug` along x laid over it from `-0.9` to `0.9`.
fn straight(slug: &'static str, passes: usize) -> Sheet {
    let mut sheet = Sheet::new(2.6, 0.7, 0.008);
    let shape = shape_of(slug);
    let centres = resample(&[Vec3::new(-0.9, 0.0, 0.0), Vec3::new(0.9, 0.0, 0.0)], shape.gap() * R);
    for _ in 0..passes {
        stroke(&mut sheet.m, &shape, &centres, R, 0.1);
    }
    sheet
}

/// The crests of a profile: the places where it tops out, with the rises and falls under 8% of the highest not counted (hysteresis), as (index, height).
fn crests(p: &[f32]) -> Vec<(usize, f32)> {
    let top = p.iter().cloned().fold(0.0f32, f32::max);
    let (mut out, mut low, mut best) = (Vec::new(), p[0], (0usize, p[0]));
    let mut rising = true;
    for (i, &h) in p.iter().enumerate() {
        if rising {
            if h > best.1 {
                best = (i, h);
            } else if best.1 - h > 0.08 * top {
                if best.1 > 0.2 * top && best.1 - low > 0.08 * top {
                    out.push(best);
                }
                rising = false;
                low = h;
            }
        } else if h < low {
            low = h;
        } else if h - low > 0.08 * top {
            rising = true;
            best = (i, h);
        }
    }
    if rising && best.1 > 0.2 * top && best.1 - low > 0.08 * top {
        out.push(best);
    }
    out
}

/// How much `f` at the middle of the stroke (x from -0.45 to 0.45) differs along it, as a share of its largest.
fn along_variation(sheet: &Sheet, f: impl Fn(&Sheet, f32) -> f32) -> f32 {
    let v: Vec<f32> = (0..=36).map(|i| f(sheet, -0.45 + 0.9 * i as f32 / 36.0)).collect();
    let (lo, hi) = (v.iter().cloned().fold(f32::MAX, f32::min), v.iter().cloned().fold(0.0f32, f32::max));
    (hi - lo) / hi
}

#[test]
fn a_seam_stroke_is_two_level_lips_with_a_bare_channel_between_all_along_it() {
    let sheet = straight("seam", 1);
    // At every sample along the middle of the stroke the channel is lower than both lips, and by a lot.
    for i in 0..=36 {
        let x = -0.45 + 0.9 * i as f32 / 36.0;
        let p = sheet.across(x, 1.2 * R, 49);
        let (left, right) = (p[..24].iter().cloned().fold(0.0, f32::max), p[25..].iter().cloned().fold(0.0, f32::max));
        let mid = p[24];
        assert!(left > 0.002 && right > 0.002, "lips at {x}: {left} {right}");
        assert!(mid < 0.03 * left.min(right), "the channel at {x} is {mid} between lips of {left} and {right}");
        assert!((left - right).abs() < 0.02 * left, "the lips at {x} match: {left} {right}");
    }
    // The lips stand the same height all along.
    assert!(along_variation(&sheet, |s, x| s.across(x, 1.2 * R, 49)[..24].iter().cloned().fold(0.0, f32::max)) < 0.03);
    // The groove is wide enough to read: 0.2 of a radius either side of the line is bare to under a tenth of the lip.
    let p = sheet.across(0.0, 1.2 * R, 49);
    let lip = p.iter().cloned().fold(0.0, f32::max);
    assert!((20..=28).all(|k| p[k] < 0.1 * lip), "{:?}", &p[20..=28]);
    // Two lips and no more.
    assert_eq!(crests(&p).len(), 2, "{:?}", crests(&p));
}

#[test]
fn a_folds_stroke_is_three_broad_soft_ridges_that_run_level_along_it() {
    let sheet = straight("folds", 1);
    let top = sheet.across(0.0, 1.2 * R, 97).iter().cloned().fold(0.0, f32::max);
    for i in 0..=18 {
        let x = -0.45 + 0.9 * i as f32 / 18.0;
        let p = sheet.across(x, 1.2 * R, 97);
        let c = crests(&p);
        assert_eq!(c.len(), 3, "three folds at {x}: {c:?}");
        // Soft: no step in the height between neighbouring samples (0.025 of a radius apart) bigger than a tenth of the highest.
        let step = p.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(step < 0.1 * top, "a step of {step} against {top} at {x}");
        // Broad: each stands more than half a radius across at half its height.
        for &(k, h) in &c {
            let (mut a, mut b) = (k, k);
            while a > 0 && p[a] > 0.5 * h {
                a -= 1;
            }
            while b + 1 < p.len() && p[b] > 0.5 * h {
                b += 1;
            }
            assert!((b - a) as f32 * 2.4 * R / 96.0 > 0.5 * R, "a fold {} of a radius across at {x}", (b - a) as f32 * 2.4 / 96.0);
        }
    }
    // Different widths: not three of a kind.
    let p = sheet.across(0.0, 1.2 * R, 97);
    let c = crests(&p);
    assert!(c[1].1 > c[0].1 * 1.1 && c[1].1 > c[2].1 * 1.05, "the middle fold is the fullest: {c:?}");
    assert!(along_variation(&sheet, |s, x| s.across(x, 1.2 * R, 97).iter().cloned().fold(0.0, f32::max)) < 0.03);
}

#[test]
fn a_pleats_stroke_is_three_evenly_spaced_pleats_each_a_long_ramp_and_a_short_drop() {
    let sheet = straight("pleats", 1);
    for i in 0..=18 {
        let x = -0.45 + 0.9 * i as f32 / 18.0;
        let p = sheet.across(x, 1.2 * R, 97);
        let c = crests(&p);
        assert_eq!(c.len(), 3, "three pleats at {x}: {c:?}");
        // Evenly spaced: two thirds of a radius apart, to a few hundredths of a radius.
        let step = 2.4 * R / 96.0;
        for w in c.windows(2) {
            let gap = (w[1].0 as f32 - w[0].0 as f32) * step;
            assert!((gap - R * 2.0 / 3.0).abs() < 0.15 * R, "pleats {gap} apart at {x}");
        }
        // Each rises over at least twice the run it drops in, the same way round.
        for &(k, h) in &c {
            let (mut a, mut b) = (k, k);
            while a > 0 && p[a] > 0.1 * h {
                a -= 1;
            }
            while b + 1 < p.len() && p[b] > 0.1 * h {
                b += 1;
            }
            let (rise, drop) = ((k - a) as f32, (b - k) as f32);
            assert!(rise >= 2.0 * drop, "a pleat rises over {rise} samples and drops over {drop} at {x}");
        }
    }
    assert!(along_variation(&sheet, |s, x| s.across(x, 1.2 * R, 97).iter().cloned().fold(0.0, f32::max)) < 0.03);
}

#[test]
fn going_over_a_fold_tip_stroke_again_deepens_it_and_keeps_its_form() {
    for slug in ["seam", "folds", "pleats"] {
        let (one, three) = (straight(slug, 1), straight(slug, 3));
        let (a, b) = (one.across(0.0, 1.2 * R, 97), three.across(0.0, 1.2 * R, 97));
        let top = a.iter().cloned().fold(0.0, f32::max);
        // Three passes stand three times as high, to within a few hundredths.
        for (k, (x, y)) in a.iter().zip(&b).enumerate() {
            assert!((y - 3.0 * x).abs() < 0.15 * 3.0 * top, "{slug}: at {k} one pass is {x}, three are {y}");
        }
        assert_eq!(crests(&a).len(), crests(&b).len(), "{slug}: the folds are the same folds");
    }
}

#[test]
fn a_fold_tip_stroke_round_a_bend_keeps_its_form_all_the_way_round() {
    // An arc of five radii about the point (0, 0, c), laid on the sheet as dabs a gap apart, read along its radius at several angles.
    let rad = 5.0 * R;
    let c = 0.35;
    for slug in ["seam", "folds", "pleats"] {
        let mut sheet = Sheet::new(2.4, 1.6, 0.008);
        let shape = shape_of(slug);
        let arc: Vec<Vec3> = (0..=200)
            .map(|i| {
                let a = -0.7 + 1.4 * i as f32 / 200.0;
                Vec3::new(rad * a.sin(), 0.0, c - rad * a.cos())
            })
            .collect();
        let centres = resample(&arc, shape.gap() * R);
        stroke(&mut sheet.m, &shape, &centres, R, 0.1);
        let at = |a: f32| -> Vec<f32> {
            (0..=96)
                .map(|i| {
                    let off = -1.2 * R + 2.4 * R * i as f32 / 96.0;
                    // Across the arc at its angle, `off` towards its centre.
                    sheet.height((rad - off) * a.sin(), c - (rad - off) * a.cos())
                })
                .collect()
        };
        let mid = at(0.0);
        let top = mid.iter().cloned().fold(0.0, f32::max);
        assert!(top > 0.001, "{slug}: {top}");
        for a in [-0.3f32, -0.15, 0.15, 0.3] {
            let p = at(a);
            let worst = p.iter().zip(&mid).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max);
            assert!(worst < 0.2 * top, "{slug}: at {a} radians the section differs from the middle's by {worst} of {top}");
            assert_eq!(crests(&p).len(), crests(&mid).len(), "{slug} at {a}");
        }
    }
}

#[test]
fn a_line_tip_waits_for_the_stroke_to_have_a_heading_so_its_start_isnt_a_stub() {
    let shape = shape_of("seam");
    let mut m = SculptMesh::icosphere(5, 1.0);
    let start = m.pos.clone();
    let centres = resample(&bent_path(0.8, 1.6), shape.gap() * 0.1);
    let mut s = Stroke::begin(Tool::Draw, &m, Before::default());
    s.shaped(shape.clone(), Vec3::X);
    let mut d = Dirty::default();
    d.begin(m.pos.len());
    let mut first = None;
    for (i, &centre) in centres.iter().take(8).enumerate() {
        s.dab(&mut m, Dab { centre, radius: 0.1, strength: 0.3, invert: false }, &mut d);
        d.finish(&mut m);
        d.begin(m.pos.len());
        let moved = m.pos.iter().zip(&start).any(|(a, b)| a.distance(*b) > 1e-7);
        if moved && first.is_none() {
            first = Some(i);
        }
        assert_eq!(moved, s.heading().is_some(), "dab {i}: the clay moves once there is a heading");
    }
    assert!(first.is_some_and(|i| (1..=4).contains(&i)), "it began at dab {first:?}");
    // A stitch is a mark of its own and is laid at once, square to the view, as a press.
    let mut m = SculptMesh::icosphere(5, 1.0);
    let start = m.pos.clone();
    let mut s = Stroke::begin(Tool::Draw, &m, Before::default());
    s.shaped(shape_of("runstitch"), Vec3::X);
    let mut d = Dirty::default();
    d.begin(m.pos.len());
    s.dab(&mut m, Dab { centre: Vec3::Y, radius: 0.1, strength: 0.3, invert: false }, &mut d);
    assert!(m.pos.iter().zip(&start).any(|(a, b)| a.distance(*b) > 1e-7));
}
