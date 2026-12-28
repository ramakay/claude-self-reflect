//! Whether the terminal takes the pane's pictures as fast as they come. While it does not, the
//! person's keys stand behind those pictures: on a busy computer a key reached the pane seconds
//! after it was pressed, and each time the pane itself stood in a write. So what ends by itself
//! after a countdown (a dream that goes to the agent) asks here first.
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

/// A write that takes longer than this is slow. Usually it is a few milliseconds.
const SLOW: Duration = Duration::from_millis(150);
/// For this long after a slow write a key may still be on its way.
const AFTER: Duration = Duration::from_secs(3);

#[derive(Clone, Copy)]
struct Pace {
    /// The write that runs now began then.
    writing: Option<Instant>,
    /// The last slow write ended then.
    slow: Option<Instant>,
}
impl Pace {
    const NEW: Self = Self {
        writing: None,
        slow: None,
    };
    fn end(&mut self, now: Instant) {
        let began = self.writing.take();
        if began.is_some_and(|began| now.duration_since(began) >= SLOW) {
            self.slow = Some(now);
        }
    }
    fn keeps_up(&self, now: Instant) -> bool {
        let since = |at: Option<Instant>| at.map(|at| now.saturating_duration_since(at));
        since(self.writing).is_none_or(|runs| runs < SLOW)
            && since(self.slow).is_none_or(|ago| ago >= AFTER)
    }
}
static PACE: Mutex<Pace> = Mutex::new(Pace::NEW);
fn pace() -> std::sync::MutexGuard<'static, Pace> {
    PACE.lock().unwrap_or_else(|gone| gone.into_inner())
}

/// One write to the terminal, from here until it is dropped.
pub struct Writing(());
impl Writing {
    pub fn begin() -> Self {
        pace().writing = Some(Instant::now());
        Self(())
    }
}
impl Drop for Writing {
    fn drop(&mut self) {
        pace().end(Instant::now());
    }
}

/// Whether a key that was pressed a moment ago has reached the pane by now.
pub(super) fn keeps_up() -> bool {
    pace().keeps_up(Instant::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_write_counts_while_it_runs_and_for_a_moment_after() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut pace = Pace::NEW;
        assert!(pace.keeps_up(at(0)), "nothing was written yet");
        pace.writing = Some(at(0));
        assert!(pace.keeps_up(at(100)));
        assert!(!pace.keeps_up(at(200)), "it stands in a write");
        pace.end(at(2_000));
        assert!(!pace.keeps_up(at(4_900)));
        assert!(pace.keeps_up(at(5_000)));
        // Quick ones say nothing, and do not end the wait after a slow one either.
        pace.slow = Some(at(6_000));
        pace.writing = Some(at(6_100));
        pace.end(at(6_110));
        assert!(!pace.keeps_up(at(6_200)));
        assert!(pace.keeps_up(at(9_000)));
    }
}
