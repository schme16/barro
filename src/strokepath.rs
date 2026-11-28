//! Turns the pen's samples into dabs along the path it really took.
//!
//! A frame can hold a dozen pen samples, each with its own pressure. `Walker` goes along the
//! lines between them, carrying how far it has come since its last dab across samples and across
//! frames, so a corner is cut no more than the pen cut it and the dabs stay evenly spaced all
//! the way round a bend. When a frame's path would need more dabs than the budget allows, the
//! spacing for that frame widens (and the dabs it still lays are stronger to match), so a fast
//! flick costs about what a slow stroke does and keeps its shape.

use egui::Pos2;

/// Where a dab goes and how hard it presses, 0..1 and through the pressure curve already.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub at: Pos2,
    pub pressure: f32,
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
                out.push((Spot { at: self.at.at + (s.at - self.at.at) * t, pressure: self.at.pressure + (s.pressure - self.at.pressure) * t }, boost));
            }
            self.owed += len - used;
            self.at = *s;
        }
    }
}

/// The pressure each of `moves` pointer positions carries, given the pressures the pen reported
/// since last frame (oldest first): the same count is matched one to one, otherwise the pen's
/// readings are stretched along the positions, so a frame's last position always gets its last
/// reading. No readings gives `fallback` throughout.
pub fn pair(moves: usize, readings: &[f32], fallback: f32) -> Vec<f32> {
    let m = readings.len();
    (0..moves)
        .map(|i| {
            if m == 0 {
                return fallback;
            }
            let f = (((i + 1) * m) as f32 / moves as f32 - 1.0).max(0.0);
            let lo = f.floor() as usize;
            let hi = (lo + 1).min(m - 1);
            readings[lo] + (readings[hi] - readings[lo]) * (f - lo as f32)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spot(x: f32, y: f32, pressure: f32) -> Spot {
        Spot { at: Pos2::new(x, y), pressure }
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
        assert_eq!(pair(3, &[0.1, 0.2, 0.3], 1.0), vec![0.1, 0.2, 0.3]);
        assert_eq!(pair(1, &[0.1, 0.2, 0.3], 1.0), vec![0.3]);
        assert_eq!(pair(2, &[], 0.7), vec![0.7, 0.7]);
        // Twice as many readings as positions: each position takes the later of its two.
        assert_eq!(pair(2, &[0.0, 0.25, 0.5, 1.0], 1.0), vec![0.25, 1.0]);
        // More positions than readings: pressure ramps between them.
        let p = pair(4, &[0.0, 1.0], 1.0);
        assert!(p.windows(2).all(|w| w[0] <= w[1]) && p[3] == 1.0);
    }
}
