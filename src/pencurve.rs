//! The pressure curves: a line through a few points you can drag, from how hard the pen presses
//! (across) to how much that does (up). One curve is for strength and one for size, so a light
//! touch can paint softly and still draw a full-width line, or the other way round.
//!
//! The line between points is a monotone cubic: smooth, and it never dips or overshoots between
//! two points, so pressing harder can't do less.

/// The most points a curve holds, the two ends included.
pub const MAX_POINTS: usize = 9;
/// How close two points' pressures get, so a dragged point can't land on its neighbour.
const GAP: f32 = 0.02;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Curve {
    /// Pressure and result, both 0..1, left to right. The first is at pressure 0 and the last at 1.
    pub points: Vec<[f32; 2]>,
}

impl Default for Curve {
    fn default() -> Self {
        Curve::even()
    }
}

impl Curve {
    /// A straight line: the pen does what it says.
    pub fn even() -> Curve {
        Curve { points: vec![[0.0, 0.0], [1.0, 1.0]] }
    }

    fn of(points: &[[f32; 2]]) -> Curve {
        Curve { points: points.to_vec() }
    }

    /// Puts a curve read from a file right: sorted, in range, ends in place, no more than the limit.
    pub fn fixed(mut self) -> Curve {
        self.points.retain(|p| p[0].is_finite() && p[1].is_finite());
        for p in &mut self.points {
            *p = [p[0].clamp(0.0, 1.0), p[1].clamp(0.0, 1.0)];
        }
        self.points.sort_by(|a, b| a[0].total_cmp(&b[0]));
        self.points.dedup_by(|b, a| b[0] - a[0] < GAP * 0.5);
        if self.points.is_empty() {
            return Curve::even();
        }
        self.points.truncate(MAX_POINTS);
        let first_y = self.points[0][1];
        let last_y = self.points[self.points.len() - 1][1];
        self.points[0][0] = 0.0;
        if self.points.len() == 1 {
            self.points.push([1.0, last_y.max(first_y)]);
        } else {
            let n = self.points.len();
            self.points[n - 1][0] = 1.0;
        }
        self
    }

    #[cfg(test)]
    pub fn is_even(&self) -> bool {
        self.points == Curve::even().points
    }

    /// What `pressure` (0..1) comes to.
    pub fn apply(&self, pressure: f32) -> f32 {
        let pts = &self.points;
        let x = pressure.clamp(0.0, 1.0);
        let n = pts.len();
        if n < 2 {
            return x;
        }
        // The segment x is in, and the slope at each of its ends.
        let i = pts.windows(2).position(|w| x <= w[1][0]).unwrap_or(n - 2);
        let (a, b) = (pts[i], pts[i + 1]);
        let h = (b[0] - a[0]).max(1e-6);
        let slope = |k: usize| (pts[k + 1][1] - pts[k][1]) / (pts[k + 1][0] - pts[k][0]).max(1e-6);
        let secant = slope(i);
        let tangent = |k: usize| {
            // Fritsch and Carlson: the mean of the two neighbouring slopes, none where they
            // disagree about the way it goes, and never steeper than three times either.
            if k == 0 {
                return slope(0);
            }
            if k == n - 1 {
                return slope(n - 2);
            }
            let (l, r) = (slope(k - 1), slope(k));
            if l * r <= 0.0 { 0.0 } else { 2.0 * l * r / (l + r) }
        };
        let (mut m0, mut m1) = (tangent(i), tangent(i + 1));
        if secant == 0.0 {
            m0 = 0.0;
            m1 = 0.0;
        } else {
            let (p, q) = (m0 / secant, m1 / secant);
            let s = p * p + q * q;
            if s > 9.0 {
                let k = 3.0 / s.sqrt();
                m0 *= k;
                m1 *= k;
            }
        }
        let t = ((x - a[0]) / h).clamp(0.0, 1.0);
        let (t2, t3) = (t * t, t * t * t);
        let y = (2.0 * t3 - 3.0 * t2 + 1.0) * a[1] + (t3 - 2.0 * t2 + t) * h * m0 + (-2.0 * t3 + 3.0 * t2) * b[1] + (t3 - t2) * h * m1;
        y.clamp(0.0, 1.0)
    }

    /// Adds a point at (x, y) and returns its place in the list; none when the curve is full or x
    /// is too near a point already.
    pub fn add(&mut self, x: f32, y: f32) -> Option<usize> {
        let x = x.clamp(0.0, 1.0);
        if self.points.len() >= MAX_POINTS || self.points.iter().any(|p| (p[0] - x).abs() < GAP) {
            return None;
        }
        let at = self.points.iter().position(|p| p[0] > x).unwrap_or(self.points.len());
        self.points.insert(at, [x, y.clamp(0.0, 1.0)]);
        Some(at)
    }

    /// Moves point `i`. The two ends only move up and down, and the rest stay between their neighbours.
    pub fn move_to(&mut self, i: usize, x: f32, y: f32) {
        let n = self.points.len();
        if i >= n {
            return;
        }
        let x = if i == 0 {
            0.0
        } else if i == n - 1 {
            1.0
        } else {
            x.clamp(self.points[i - 1][0] + GAP, self.points[i + 1][0] - GAP)
        };
        self.points[i] = [x, y.clamp(0.0, 1.0)];
    }

    /// Takes a point out; the ends stay, and so do the last two.
    pub fn remove(&mut self, i: usize) -> bool {
        if i == 0 || i + 1 >= self.points.len() {
            return false;
        }
        self.points.remove(i);
        true
    }
}

/// A shape to start from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Preset {
    Even,
    Soft,
    Firm,
    Smooth,
    Floor,
    Early,
}

impl Preset {
    pub const ALL: [Preset; 6] = [Preset::Even, Preset::Soft, Preset::Firm, Preset::Smooth, Preset::Floor, Preset::Early];

    pub fn name(self) -> &'static str {
        match self {
            Preset::Even => "Even",
            Preset::Soft => "Soft",
            Preset::Firm => "Firm",
            Preset::Smooth => "S-curve",
            Preset::Floor => "Never thin",
            Preset::Early => "Full early",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Preset::Even => "A straight line: half the pressure does half as much",
            Preset::Soft => "A light touch already does a lot; good for a heavy hand",
            Preset::Firm => "You have to press to get much; good for a light hand",
            Preset::Smooth => "Gentle at both ends, quick in the middle",
            Preset::Floor => "Even the lightest touch does a fifth, so strokes never thin to nothing",
            Preset::Early => "Full effect by about 70% pressure, for a pen that never quite reaches its top",
        }
    }

    pub fn curve(self) -> Curve {
        match self {
            Preset::Even => Curve::even(),
            Preset::Soft => Curve::of(&[[0.0, 0.0], [0.25, 0.5], [0.6, 0.85], [1.0, 1.0]]),
            Preset::Firm => Curve::of(&[[0.0, 0.0], [0.5, 0.2], [0.8, 0.55], [1.0, 1.0]]),
            Preset::Smooth => Curve::of(&[[0.0, 0.0], [0.3, 0.15], [0.7, 0.85], [1.0, 1.0]]),
            Preset::Floor => Curve::of(&[[0.0, 0.2], [1.0, 1.0]]),
            Preset::Early => Curve::of(&[[0.0, 0.0], [0.7, 1.0], [1.0, 1.0]]),
        }
    }

    /// The preset this curve is, if it is one.
    pub fn of_curve(c: &Curve) -> Option<Preset> {
        Preset::ALL.into_iter().find(|p| p.curve() == *c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn even_is_a_straight_line() {
        let c = Curve::even();
        for x in [0.0, 0.1, 0.5, 0.93, 1.0] {
            assert!((c.apply(x) - x).abs() < 1e-5, "{x}");
        }
    }

    #[test]
    fn every_preset_runs_up_and_never_back() {
        for p in Preset::ALL {
            let c = p.curve();
            let mut last = c.apply(0.0);
            for i in 1..=200 {
                let y = c.apply(i as f32 / 200.0);
                assert!(y >= last - 1e-5, "{p:?} dips at {i}: {last} then {y}");
                assert!((0.0..=1.0).contains(&y));
                last = y;
            }
        }
    }

    #[test]
    fn presets_bend_the_way_they_say() {
        assert!(Preset::Soft.curve().apply(0.25) > 0.4);
        assert!(Preset::Firm.curve().apply(0.5) < 0.3);
        assert!((Preset::Floor.curve().apply(0.0) - 0.2).abs() < 1e-5);
        assert!((Preset::Early.curve().apply(0.7) - 1.0).abs() < 1e-5);
        assert!((Preset::Early.curve().apply(1.0) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn a_curve_passes_through_its_points() {
        let c = Curve::of(&[[0.0, 0.1], [0.4, 0.8], [0.6, 0.3], [1.0, 1.0]]);
        for p in &c.points {
            assert!((c.apply(p[0]) - p[1]).abs() < 1e-5, "{p:?}");
        }
    }

    #[test]
    fn points_are_added_moved_and_removed_within_their_limits() {
        let mut c = Curve::even();
        assert_eq!(c.add(0.5, 0.9), Some(1));
        assert_eq!(c.add(0.505, 0.1), None, "too near");
        // Dragged past its neighbour, the point stops short of it.
        c.add(0.8, 0.95);
        c.move_to(1, 0.95, 0.4);
        assert!(c.points[1][0] < c.points[2][0]);
        // The ends only go up and down.
        c.move_to(0, 0.5, 0.3);
        assert_eq!(c.points[0], [0.0, 0.3]);
        c.move_to(3, 0.2, 0.6);
        assert_eq!(c.points[3], [1.0, 0.6]);
        assert!(!c.remove(0) && !c.remove(3));
        assert!(c.remove(1) && c.points.len() == 3);
        while c.add(c.points.len() as f32 * 0.1 + 0.05, 0.5).is_some() {}
        assert_eq!(c.points.len(), MAX_POINTS);
    }

    #[test]
    fn a_curve_from_a_file_is_put_right() {
        let c = Curve { points: vec![[0.7, 2.0], [0.2, -1.0], [0.2, 0.5], [f32::NAN, 0.3]] }.fixed();
        assert_eq!(c.points.first().unwrap()[0], 0.0);
        assert_eq!(c.points.last().unwrap()[0], 1.0);
        assert!(c.points.windows(2).all(|w| w[0][0] < w[1][0]));
        assert!(c.points.iter().all(|p| (0.0..=1.0).contains(&p[1])));
        assert!(Curve { points: vec![] }.fixed().is_even());
    }

    #[test]
    fn it_round_trips_through_json() {
        let c = Preset::Soft.curve();
        let back: Curve = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(c, back);
        assert_eq!(Preset::of_curve(&back), Some(Preset::Soft));
    }
}
