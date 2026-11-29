//! How long a frame has, so work that comes in slices (the History scrub, dynamic topology's undo) can take what the frame has
//! room for instead of a fixed few milliseconds. The interval is read off the window's own frames: with vsync on, a frame
//! that keeps up lasts one refresh, whatever the display, so the quiet end of the intervals seen lately is the refresh interval.

use std::time::Instant;

/// Intervals shorter than this are two looks at the clock in one frame, and longer than this are the window waking from rest,
/// not a frame in a run of them: neither says how long a frame has.
const MIN_MS: f32 = 1.0;
const MAX_MS: f32 = 100.0;
/// How many of the latest intervals are kept, and how many it takes before they are believed.
const KEPT: usize = 48;
const ENOUGH: usize = 12;
/// A run of frames starts with a few that come back to back (the swap chain has buffers waiting) and a frame that overruns lasts two
/// refreshes, so the interval is read from a quarter of the way up the sorted intervals: past the quick starts, short of the slow ones.
const QUIET: f32 = 0.25;

/// The time a frame must leave unused, out of its interval: a quarter of it, and at least a millisecond. A frame's cost varies about
/// a third either side of its mean, and the slice is sized from the mean.
const MARGIN_SHARE: f32 = 0.25;
const MARGIN_MIN_MS: f32 = 1.0;
/// What a slice of work may be given: never less than the two milliseconds it always had (the walk always makes some way, and a window
/// that isn't vsynced, as the bench's isn't, has no interval to read), never more than a frame's ceiling allows (a slow window isn't asked
/// for a half-second frame in one go).
const BUDGET_MIN_MS: f32 = 2.0;
/// A frame is taken to be no longer than this (a 30 Hz display) when it is shared out. Some windows wait a fixed time after their work (the
/// hidden display's presenting does), so their interval grows with what a slice is given; without a ceiling that would feed itself.
const INTERVAL_MAX_MS: f32 = 33.4;

/// The milliseconds a slice of work may take in a frame of `interval_ms`, whose other work (drawing, the interface) takes `rest_ms`:
/// what is left after the rest and the margin, held to the limits above.
pub fn slice_budget_ms(interval_ms: f32, rest_ms: f32) -> f32 {
    let interval_ms = interval_ms.min(INTERVAL_MAX_MS);
    let margin = (interval_ms * MARGIN_SHARE).max(MARGIN_MIN_MS);
    (interval_ms - rest_ms.max(0.0) - margin).max(BUDGET_MIN_MS)
}

/// The interval between the window's frames, as seen lately. `BARRO_FRAME_MS=<ms>` fixes it by hand (to see what a slower display would
/// ask for; the frames themselves still come as fast as the window makes them).
pub struct FrameClock {
    last: Option<Instant>,
    seen: Vec<f32>,
    next: usize,
    fixed: Option<f32>,
}

impl FrameClock {
    pub fn new() -> Self {
        let fixed = std::env::var("BARRO_FRAME_MS").ok().and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite() && *v > 0.0);
        FrameClock { last: None, seen: Vec::with_capacity(KEPT), next: 0, fixed }
    }

    /// A frame has begun.
    pub fn tick(&mut self, now: Instant) {
        if let Some(last) = self.last {
            self.note((now - last).as_secs_f32() * 1000.0);
        }
        self.last = Some(now);
    }

    /// An interval between two frames, in milliseconds.
    pub fn note(&mut self, ms: f32) {
        if !(MIN_MS..=MAX_MS).contains(&ms) {
            return;
        }
        if self.seen.len() < KEPT {
            self.seen.push(ms);
        } else {
            self.seen[self.next] = ms;
            self.next = (self.next + 1) % KEPT;
        }
    }

    /// How long a frame has, once enough have been seen (until then nobody can say, and the slice stays what it was).
    pub fn interval_ms(&self) -> Option<f32> {
        if self.fixed.is_some() {
            return self.fixed;
        }
        if self.seen.len() < ENOUGH {
            return None;
        }
        let mut sorted = self.seen.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        Some(sorted[((sorted.len() - 1) as f32 * QUIET) as usize])
    }

    #[cfg(test)]
    fn fixed(ms: Option<f32>) -> Self {
        FrameClock { last: None, seen: Vec::new(), next: 0, fixed: ms }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_said_until_enough_frames_were_seen() {
        let mut c = FrameClock::fixed(None);
        assert_eq!(c.interval_ms(), None);
        for _ in 0..ENOUGH - 1 {
            c.note(6.0);
        }
        assert_eq!(c.interval_ms(), None);
        c.note(6.0);
        assert_eq!(c.interval_ms(), Some(6.0));
    }

    #[test]
    fn a_steady_display_reads_as_its_refresh_interval() {
        for hz in [60.0_f32, 144.0, 165.0] {
            let mut c = FrameClock::fixed(None);
            for _ in 0..KEPT {
                c.note(1000.0 / hz);
            }
            assert!((c.interval_ms().unwrap() - 1000.0 / hz).abs() < 1e-3);
        }
    }

    #[test]
    fn a_few_quick_starts_and_a_few_overruns_do_not_move_it() {
        let mut c = FrameClock::fixed(None);
        // Back to back frames as a run begins, the refresh in the middle, a few that missed it and lasted two.
        for ms in [1.5, 2.0, 2.0, 3.0] {
            c.note(ms);
        }
        for _ in 0..30 {
            c.note(16.7);
        }
        for _ in 0..8 {
            c.note(33.4);
        }
        assert!((c.interval_ms().unwrap() - 16.7).abs() < 1e-3, "{:?}", c.interval_ms());
    }

    #[test]
    fn a_wake_from_rest_and_a_double_look_are_not_frames() {
        let mut c = FrameClock::fixed(None);
        for _ in 0..KEPT {
            c.note(6.0);
            c.note(0.01);
            c.note(2500.0);
            c.note(f32::NAN);
        }
        assert_eq!(c.interval_ms(), Some(6.0));
    }

    #[test]
    fn the_latest_frames_replace_the_oldest() {
        let mut c = FrameClock::fixed(None);
        for _ in 0..KEPT {
            c.note(6.0);
        }
        // The window moves to a slower display.
        for _ in 0..KEPT {
            c.note(16.7);
        }
        assert_eq!(c.interval_ms(), Some(16.7));
    }

    #[test]
    fn a_hand_set_interval_wins() {
        let mut c = FrameClock::fixed(Some(16.7));
        for _ in 0..KEPT {
            c.note(3.0);
        }
        assert_eq!(c.interval_ms(), Some(16.7));
    }

    #[test]
    fn the_slice_is_what_the_frame_has_left_after_the_rest_and_a_margin() {
        // 60 Hz with 1.5 ms of other work: 16.7 less 1.5 less a quarter.
        let b = slice_budget_ms(16.7, 1.5);
        assert!((b - (16.7 - 1.5 - 4.175)).abs() < 1e-3, "{b}");
        // 165 Hz has far less to give, and a faster display never gives more than a slower one.
        let fast = slice_budget_ms(6.06, 1.5);
        assert!(fast > BUDGET_MIN_MS && fast < 3.5, "{fast}");
        assert!(fast < b);
    }

    #[test]
    fn the_frame_stays_inside_its_interval() {
        // The slice, the rest and the margin never add to more than the interval, wherever there is room for them.
        for interval in [6.0_f32, 8.3, 11.1, 16.7, 33.3] {
            for rest in [0.0_f32, 1.0, 2.5, 4.0] {
                let b = slice_budget_ms(interval, rest);
                let floor_hit = b <= BUDGET_MIN_MS + 1e-4;
                assert!(floor_hit || rest + b <= interval - interval * MARGIN_SHARE + 1e-3, "{interval} {rest} {b}");
            }
        }
    }

    #[test]
    fn a_busy_frame_still_gets_the_least_and_a_slow_one_no_more_than_the_most() {
        assert_eq!(slice_budget_ms(6.0, 20.0), BUDGET_MIN_MS);
        assert_eq!(slice_budget_ms(6.0, f32::MAX), BUDGET_MIN_MS);
        // A slow display (or a window that waits a fixed time after its work) is held to the ceiling, so the slice cannot feed itself.
        assert_eq!(slice_budget_ms(100.0, 1.0), slice_budget_ms(INTERVAL_MAX_MS, 1.0));
        assert!(slice_budget_ms(100.0, 1.0) < 25.0);
        // A negative rest (clocks that disagree) counts as none.
        assert_eq!(slice_budget_ms(16.7, -5.0), slice_budget_ms(16.7, 0.0));
    }
}
