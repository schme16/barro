//! The stabiliser: the brush trails the pen on a string. It stays where it is until the pen pulls
//! the string tight, then follows, so a wobble shorter than the string never reaches the clay and
//! a shaky hand still draws a smooth line. It works on the pen's samples as they arrive (all of a
//! frame's, in order), so a quick stroke is steadied as truly as a slow one.

use egui::Pos2;

/// The string's longest, in points, at the top of the slider.
pub const LONGEST: f32 = 80.0;

/// Where the brush is, on its string.
#[derive(Clone, Copy, Debug)]
pub struct Lazy {
    pub brush: Pos2,
}

impl Lazy {
    pub fn new(at: Pos2) -> Lazy {
        Lazy { brush: at }
    }

    /// The brush's new place for a pen at `pen`, or none while the string is slack.
    pub fn follow(&mut self, pen: Pos2, reach: f32) -> Option<Pos2> {
        let d = pen - self.brush;
        let l = d.length();
        if l <= reach {
            return None;
        }
        self.brush += d * ((l - reach) / l);
        Some(self.brush)
    }

    /// Where the string is when the pen is at `pen` (for drawing it): none when slack.
    pub fn string(&self, pen: Pos2, reach: f32) -> Option<[Pos2; 2]> {
        ((pen - self.brush).length() > reach.max(1.0)).then_some([self.brush, pen])
    }
}

/// The string's length for a slider value 0..1, in points (none when it's off).
pub fn reach(amount: f32) -> Option<f32> {
    (amount >= 0.005).then(|| amount.clamp(0.0, 1.0) * LONGEST)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wobble_shorter_than_the_string_goes_nowhere() {
        let mut l = Lazy::new(Pos2::ZERO);
        for p in [Pos2::new(3.0, 4.0), Pos2::new(-5.0, 2.0), Pos2::new(1.0, -9.0)] {
            assert_eq!(l.follow(p, 10.0), None);
        }
        assert_eq!(l.brush, Pos2::ZERO);
    }

    #[test]
    fn a_pull_brings_the_brush_to_a_string_length_behind() {
        let mut l = Lazy::new(Pos2::ZERO);
        let at = l.follow(Pos2::new(30.0, 0.0), 10.0).unwrap();
        assert!((at.x - 20.0).abs() < 1e-4 && at.y.abs() < 1e-4);
        // Pulled on along the same line, it keeps the same distance behind.
        let at = l.follow(Pos2::new(50.0, 0.0), 10.0).unwrap();
        assert!((at.x - 40.0).abs() < 1e-4);
    }

    #[test]
    fn a_bigger_string_cuts_a_corner_further() {
        // The pen goes right, then straight up; where the brush has got to when the pen is at the top.
        let behind = |reach: f32| {
            let mut l = Lazy::new(Pos2::ZERO);
            for i in 1..=100 {
                let p = if i <= 50 { Pos2::new(i as f32 * 2.0, 0.0) } else { Pos2::new(100.0, (i - 50) as f32 * 2.0) };
                l.follow(p, reach);
            }
            Pos2::new(100.0, 100.0).distance(l.brush)
        };
        assert!(behind(30.0) > behind(5.0));
    }

    #[test]
    fn off_below_a_whisker() {
        assert_eq!(reach(0.0), None);
        assert_eq!(reach(0.5), Some(40.0));
        assert_eq!(reach(2.0), Some(LONGEST));
    }

    #[test]
    fn the_string_is_only_drawn_when_it_is_taut() {
        let l = Lazy::new(Pos2::ZERO);
        assert_eq!(l.string(Pos2::new(5.0, 0.0), 10.0), None);
        assert!(l.string(Pos2::new(50.0, 0.0), 10.0).is_some());
    }
}
