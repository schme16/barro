//! Turns the pen's samples into dabs along the path it really took.
//!
//! A frame can hold a dozen pen samples, each with its own pressure. `Walker` goes along the
//! lines between them, carrying how far it has come since its last dab across samples and across
//! frames, so a corner is cut no more than the pen cut it and the dabs stay evenly spaced all
//! the way round a bend. When a frame's path would need more dabs than the budget allows, the
//! spacing for that frame widens (and the dabs it still lays are stronger to match), so a fast
//! flick costs about what a slow stroke does and keeps its shape.

use egui::Pos2;

/// Where a dab goes and what the pen was doing there: how hard it presses and how big, both
/// through their pressure curves already, and how it leans.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub at: Pos2,
    pub pressure: f32,
    pub size: f32,
    pub tilt: [f32; 2],
}

impl Spot {
    fn between(a: &Spot, b: &Spot, t: f32) -> Spot {
        let mix = |x: f32, y: f32| x + (y - x) * t;
        Spot { at: a.at + (b.at - a.at) * t, pressure: mix(a.pressure, b.pressure), size: mix(a.size, b.size), tilt: [mix(a.tilt[0], b.tilt[0]), mix(a.tilt[1], b.tilt[1])] }
    }
}

/// What the pen reported at one moment, through the curves: the strength and size it presses
/// with, its lean, and where it says it is when the window system tells us that.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    pub strength: f32,
    pub size: f32,
    pub tilt: [f32; 2],
    pub at: Option<Pos2>,
}

impl Reading {
    /// A mouse, or a pen that isn't down: full strength and size, no lean.
    pub const PLAIN: Reading = Reading { strength: 1.0, size: 1.0, tilt: [0.0, 0.0], at: None };

    fn spot(&self, at: Pos2) -> Spot {
        Spot { at, pressure: self.strength, size: self.size, tilt: self.tilt }
    }
}

/// The most dabs one frame ever lays before it spaces them wider.
pub const MAX_DABS_PER_FRAME: usize = 48;
/// The fewest the budget cuts down to, so a slow card still gets a stroke and not a dotted line.
pub const MIN_DABS_PER_FRAME: usize = 12;

/// How many dabs fit in `budget_ms` when each has been taking `dab_ms`.
pub fn dabs_in(budget_ms: f32, dab_ms: f32) -> usize {
    ((budget_ms / dab_ms.max(1e-3)) as usize).clamp(MIN_DABS_PER_FRAME, MAX_DABS_PER_FRAME)
}

/// Spacing never widens past this many brush radii, so the dabs still overlap into a line.
const WIDEST: f32 = 0.4;

pub struct Walker {
    /// The last sample taken in, where the next line starts.
    at: Spot,
    /// How far the path has gone since the last dab.
    owed: f32,
}

impl Walker {
    /// Starts at the stroke's first dab.
    pub fn new(at: Spot) -> Walker {
        Walker { at, owed: 0.0 }
    }

    /// Walks the path through `samples` and puts the dabs it passes into `out`, each with the
    /// strength multiplier the merging asks for. `spacing` is the gap between dabs in points;
    /// `radius` is the brush's, so merged dabs never spread past a fraction of it; `max_dabs` is
    /// what the frame can afford (see `dabs_in`).
    pub fn walk(&mut self, samples: &[Spot], spacing: f32, radius: f32, max_dabs: usize, out: &mut Vec<(Spot, f32)>) {
        let mut total = self.owed;
        let mut from = self.at.at;
        for s in samples {
            total += from.distance(s.at);
            from = s.at;
        }
        let mut step = spacing;
        if total / spacing > max_dabs as f32 {
            step = (total / max_dabs as f32).min((radius * WIDEST).max(spacing));
        }
        let boost = step / spacing;
        for s in samples {
            let len = self.at.at.distance(s.at);
            let mut used = 0.0;
            while len > 0.0 && self.owed + (len - used) >= step {
                used += step - self.owed;
                self.owed = 0.0;
                let t = used / len;
                out.push((Spot::between(&self.at, s, t), boost));
            }
            self.owed += len - used;
            self.at = *s;
        }
    }
}

/// How far the pen's own position may be from the pointer's latest and still be the same pen
/// (in points). Past it the two don't agree about where the pen is, and the pointer wins.
const AGREE: f32 = 24.0;

/// The spots a frame's pen readings and pointer moves make along the path, oldest first.
///
/// When the pen reports its own position with each reading (Wayland's tablet protocol does, and
/// stamps each with the compositor's time), the readings are the path, each at the place it was
/// read: a reading and its position are one event, so there is nothing to match by order or by
/// guess. The pointer only has to agree (its latest move is near the pen's last), which also
/// catches a pen on another window scale. Otherwise, as on X11 where raw events carry pressure
/// and not position, the same number of readings as moves go together one to one, and any other
/// number are stretched along the moves, so a frame's last move always gets its last reading.
/// No readings gives `fallback` throughout.
/// A pen's reading as a stroke takes it: `fresh` is it through the curves while the pen touches. One taken as the pen lifts off
/// keeps the last that touched (`last`), so the end of a stroke isn't laid at full size and strength as it leaves; a mouse is plain.
pub fn held(last: &mut Option<Reading>, pen_on: bool, fresh: Option<Reading>, at: Option<Pos2>) -> Reading {
    if !pen_on {
        *last = None;
        return Reading::PLAIN;
    }
    if let Some(r) = fresh {
        *last = Some(r);
    }
    Reading { at, ..last.unwrap_or(Reading::PLAIN) }
}

pub fn spots(moves: &[Pos2], readings: &[Reading], fallback: Reading) -> Vec<Spot> {
    let own: Vec<Spot> = readings.iter().filter_map(|r| r.at.map(|at| r.spot(at))).collect();
    if own.len() == readings.len()
        && let Some(last) = own.last()
        && moves.last().is_none_or(|m| m.distance(last.at) <= AGREE)
    {
        return own;
    }
    let m = readings.len();
    let n = moves.len();
    moves
        .iter()
        .enumerate()
        .map(|(i, &at)| {
            if m == 0 {
                return fallback.spot(at);
            }
            let f = (((i + 1) * m) as f32 / n as f32 - 1.0).max(0.0);
            let lo = f.floor() as usize;
            let hi = (lo + 1).min(m - 1);
            let (a, b) = (readings[lo].spot(at), readings[hi].spot(at));
            Spot::between(&a, &b, f - lo as f32)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spot(x: f32, y: f32, pressure: f32) -> Spot {
        Spot { at: Pos2::new(x, y), pressure, size: 1.0, tilt: [0.0, 0.0] }
    }

    #[test]
    fn a_pen_lifting_off_keeps_its_last_pressure_and_a_mouse_is_plain() {
        let mut last = None;
        let light = Reading { strength: 0.2, size: 0.3, ..Reading::PLAIN };
        let at = Some(Pos2::new(5.0, 6.0));
        assert_eq!(held(&mut last, true, Some(light), at), Reading { at, ..light });
        // The pen leaves the tablet: not full size and strength, but what it last pressed, where it is now.
        let lifting = held(&mut last, true, None, Some(Pos2::new(7.0, 6.0)));
        assert_eq!((lifting.strength, lifting.size, lifting.at), (0.2, 0.3, Some(Pos2::new(7.0, 6.0))));
        // A mouse forgets the pen.
        assert_eq!(held(&mut last, false, None, at), Reading::PLAIN);
        assert_eq!(held(&mut last, true, None, None), Reading::PLAIN);
    }

    fn reading(strength: f32) -> Reading {
        Reading { strength, ..Reading::PLAIN }
    }

    fn on(strength: f32, x: f32, y: f32) -> Reading {
        Reading { strength, at: Some(Pos2::new(x, y)), ..Reading::PLAIN }
    }

    fn pressures(s: &[Spot]) -> Vec<f32> {
        s.iter().map(|s| s.pressure).collect()
    }

    fn lay(w: &mut Walker, s: &[Spot], spacing: f32) -> Vec<(Spot, f32)> {
        let mut out = Vec::new();
        w.walk(s, spacing, 100.0, MAX_DABS_PER_FRAME, &mut out);
        out
    }

    #[test]
    fn a_straight_line_gets_even_dabs() {
        let mut w = Walker::new(spot(0.0, 0.0, 1.0));
        let d = lay(&mut w, &[spot(10.0, 0.0, 1.0)], 2.0);
        let xs: Vec<f32> = d.iter().map(|d| d.0.at.x).collect();
        assert_eq!(xs, vec![2.0, 4.0, 6.0, 8.0, 10.0]);
    }

    #[test]
    fn the_gap_carries_over_samples_and_frames() {
        // The same line in one go and in awkward pieces lays the same dabs.
        let whole = lay(&mut Walker::new(spot(0.0, 0.0, 1.0)), &[spot(20.0, 0.0, 1.0)], 3.0);
        let mut w = Walker::new(spot(0.0, 0.0, 1.0));
        let mut parts = lay(&mut w, &[spot(1.0, 0.0, 1.0), spot(7.5, 0.0, 1.0)], 3.0);
        parts.extend(lay(&mut w, &[spot(8.0, 0.0, 1.0), spot(20.0, 0.0, 1.0)], 3.0));
        assert_eq!(whole.len(), parts.len());
        for (a, b) in whole.iter().zip(&parts) {
            assert!((a.0.at.x - b.0.at.x).abs() < 1e-4);
        }
    }

    #[test]
    fn a_corner_is_followed_not_cut() {
        // Right 10 then down 10: dabs sit on the two legs, none on the diagonal.
        let mut w = Walker::new(spot(0.0, 0.0, 1.0));
        let d = lay(&mut w, &[spot(10.0, 0.0, 1.0), spot(10.0, 10.0, 1.0)], 3.0);
        assert!(d.iter().all(|d| d.0.at.y == 0.0 || (d.0.at.x - 10.0).abs() < 1e-4), "{d:?}");
        // The dab after the corner is 3 along the path from the one before it.
        let before = d.iter().filter(|d| d.0.at.y == 0.0).last().unwrap().0.at;
        let after = d.iter().find(|d| d.0.at.y > 0.0).unwrap().0.at;
        assert!(((10.0 - before.x) + after.y - 3.0).abs() < 1e-4);
    }

    #[test]
    fn pressure_ramps_along_the_path() {
        let mut w = Walker::new(spot(0.0, 0.0, 0.0));
        let d = lay(&mut w, &[spot(10.0, 0.0, 1.0)], 5.0);
        assert!((d[0].0.pressure - 0.5).abs() < 1e-4 && (d[1].0.pressure - 1.0).abs() < 1e-4);
    }

    #[test]
    fn a_fast_flick_stays_inside_the_budget_and_keeps_its_shape() {
        let mut w = Walker::new(spot(0.0, 0.0, 1.0));
        // Across and back 2000 points each way: spacing 1 would be 4000 dabs.
        let mut out = Vec::new();
        w.walk(&[spot(2000.0, 0.0, 1.0), spot(0.0, 40.0, 1.0)], 1.0, 500.0, MAX_DABS_PER_FRAME, &mut out);
        assert!(out.len() <= MAX_DABS_PER_FRAME + 2, "{}", out.len());
        // The turn at the far end is still there, and the dabs that remain press harder to make up.
        assert!(out.iter().any(|d| d.0.at.x > 1900.0));
        assert!(out.iter().all(|d| d.1 > 50.0));
        // A small brush doesn't spread its dabs past 0.4 of its radius, budget or not.
        let mut small = Vec::new();
        Walker::new(spot(0.0, 0.0, 1.0)).walk(&[spot(400.0, 0.0, 1.0)], 1.0, 10.0, MAX_DABS_PER_FRAME, &mut small);
        assert!((small[1].0.at.x - small[0].0.at.x - 4.0).abs() < 1e-3);
    }

    #[test]
    fn slow_dabs_get_fewer_a_frame() {
        assert_eq!(dabs_in(6.0, 0.05), MAX_DABS_PER_FRAME);
        assert_eq!(dabs_in(6.0, 0.3), 20);
        assert_eq!(dabs_in(6.0, 5.0), MIN_DABS_PER_FRAME);
        assert_eq!(dabs_in(6.0, 0.0), MAX_DABS_PER_FRAME);
        // The tighter budget spaces a path wider, still along the same line.
        let mut few = Vec::new();
        Walker::new(spot(0.0, 0.0, 1.0)).walk(&[spot(300.0, 0.0, 1.0)], 5.0, 60.0, 20, &mut few);
        assert!(few.len() <= 20 && few.last().unwrap().0.at.x > 270.0);
    }

    #[test]
    fn a_stopped_pen_lays_nothing() {
        let mut w = Walker::new(spot(5.0, 5.0, 1.0));
        assert!(lay(&mut w, &[spot(5.0, 5.0, 1.0), spot(5.0, 5.0, 0.5)], 2.0).is_empty());
    }

    #[test]
    fn readings_pair_with_positions() {
        let at = |n: usize| (0..n).map(|i| Pos2::new(i as f32, 0.0)).collect::<Vec<_>>();
        let three = [reading(0.1), reading(0.2), reading(0.3)];
        assert_eq!(pressures(&spots(&at(3), &three, Reading::PLAIN)), vec![0.1, 0.2, 0.3]);
        assert_eq!(pressures(&spots(&at(1), &three, Reading::PLAIN)), vec![0.3]);
        assert_eq!(pressures(&spots(&at(2), &[], reading(0.7))), vec![0.7, 0.7]);
        // Twice as many readings as positions: each position takes the later of its two.
        let four = [reading(0.0), reading(0.25), reading(0.5), reading(1.0)];
        assert_eq!(pressures(&spots(&at(2), &four, Reading::PLAIN)), vec![0.25, 1.0]);
        // More positions than readings: pressure ramps between them.
        let p = pressures(&spots(&at(4), &[reading(0.0), reading(1.0)], Reading::PLAIN));
        assert!(p.windows(2).all(|w| w[0] <= w[1]) && p[3] == 1.0);
    }

    #[test]
    fn a_pen_that_says_where_it_is_is_the_path() {
        // Four poses and one pointer move: the poses make the path, each with its own pressure,
        // whatever number of moves egui saw.
        let poses = [on(0.1, 0.0, 0.0), on(0.4, 5.0, 0.0), on(0.7, 10.0, 0.0), on(0.9, 15.0, 0.0)];
        let s = spots(&[Pos2::new(15.0, 1.0)], &poses, Reading::PLAIN);
        assert_eq!(pressures(&s), vec![0.1, 0.4, 0.7, 0.9]);
        assert_eq!(s[2].at, Pos2::new(10.0, 0.0));
        // No pointer move this frame still follows the poses.
        assert_eq!(spots(&[], &poses, Reading::PLAIN).len(), 4);
    }

    #[test]
    fn a_pen_far_from_the_pointer_is_not_believed() {
        // The pen's positions are on another scale or window; the pointer's moves lead and the
        // readings are matched along them.
        let poses = [on(0.2, 500.0, 500.0), on(0.8, 510.0, 500.0)];
        let moves = [Pos2::new(10.0, 10.0), Pos2::new(20.0, 10.0)];
        let s = spots(&moves, &poses, Reading::PLAIN);
        assert_eq!(s.iter().map(|s| s.at).collect::<Vec<_>>(), moves);
        assert_eq!(pressures(&s), vec![0.2, 0.8]);
        // One reading without a position among those with them is treated the same.
        let mixed = [on(0.2, 10.0, 10.0), reading(0.8)];
        assert_eq!(spots(&moves, &mixed, Reading::PLAIN).iter().map(|s| s.at).collect::<Vec<_>>(), moves);
    }

    #[test]
    fn size_and_lean_ramp_with_the_pressure() {
        let a = Reading { size: 0.2, tilt: [0.0, 0.0], ..reading(0.0) };
        let b = Reading { size: 1.0, tilt: [1.0, -1.0], ..reading(1.0) };
        let moves = [Pos2::new(0.0, 0.0), Pos2::new(1.0, 0.0)];
        let s = spots(&moves, &[a, b], Reading::PLAIN);
        assert_eq!((s[0].size, s[0].tilt), (0.2, [0.0, 0.0]));
        assert_eq!((s[1].size, s[1].tilt), (1.0, [1.0, -1.0]));
        // Mid-way along the path the walker lands halfway between them.
        let mut w = Walker::new(s[0]);
        let mut out = Vec::new();
        w.walk(&[s[1]], 0.5, 100.0, MAX_DABS_PER_FRAME, &mut out);
        assert!((out[0].0.size - 0.6).abs() < 1e-4 && (out[0].0.tilt[1] + 0.5).abs() < 1e-4);
    }
}
