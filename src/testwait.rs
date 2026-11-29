//! Waiting on the history's worker in a test with no clock deciding anything.
//!
//! A test used to poll the worker every millisecond and fail at a deadline of 20 or 30 seconds, which a machine starved for that long would have
//! reached with the answer a moment away. Here the worker rings a bell each time it finishes something (the same call that wakes the window), and a
//! waiting test sleeps on the bell, so it goes on the moment there is something to collect and a slow machine only makes it wait longer. A wait that
//! fails does so after a count of rounds with no ring at all, ten minutes at the very least, which is a hang caught, not a deadline met.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::history::History;

/// Rounds with nothing rung before a wait calls the worker hung. Each round is at least a millisecond long.
const QUIET_ROUNDS: u32 = 600_000;

#[derive(Default)]
struct Bell {
    rung: Mutex<u64>,
    sound: Condvar,
}

impl Bell {
    fn ring(&self) {
        *self.rung.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        self.sound.notify_all();
    }

    fn count(&self) -> u64 {
        *self.rung.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits for a ring after `seen` (a millisecond at most, so work that only the test's own thread can do goes on); whether one came.
    fn wait_after(&self, seen: u64) -> bool {
        let guard = self.rung.lock().unwrap_or_else(|e| e.into_inner());
        let (guard, _) = self.sound.wait_timeout_while(guard, Duration::from_millis(1), |n| *n == seen).unwrap_or_else(|e| e.into_inner());
        *guard != seen
    }
}

thread_local! {
    /// One bell for a test (a test is one thread), rung by every history it makes through [`history`].
    static BELL: Arc<Bell> = Arc::new(Bell::default());
}

/// A history whose worker rings this test's bell, for [`until`].
pub fn history(budget: usize) -> History {
    let bell = BELL.with(Arc::clone);
    History::new(budget, move || bell.ring())
}

/// Runs `step` until it says it is done, waiting on the worker's bell between goes. `step` does one frame's work (an update) and answers whether
/// there is nothing left. The count is taken before the step, so a ring that lands during it is not missed.
pub fn until(what: &str, mut step: impl FnMut() -> bool) {
    let bell = BELL.with(Arc::clone);
    let mut quiet = 0;
    loop {
        let seen = bell.count();
        if step() {
            return;
        }
        if bell.wait_after(seen) {
            quiet = 0;
        } else {
            quiet += 1;
            assert!(quiet < QUIET_ROUNDS, "{what}: the worker rang nothing for {QUIET_ROUNDS} rounds");
        }
    }
}
