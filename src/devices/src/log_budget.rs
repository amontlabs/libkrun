//! Rate limiting for log messages that a guest can trigger at will.

use std::mem;
use std::time::Instant;

/// Lets `capacity` messages through at once, and `per_second` more each second after that.
pub(crate) struct LogBudget {
    capacity: f64,
    per_second: f64,
    available: f64,
    last_refill: Option<Instant>,
    suppressed: u64,
}

impl LogBudget {
    pub(crate) const fn new(capacity: u32, per_second: u32) -> Self {
        Self {
            capacity: capacity as f64,
            per_second: per_second as f64,
            available: capacity as f64,
            last_refill: None,
            suppressed: 0,
        }
    }

    /// Ask to log one message. Returns how many were suppressed since the last one that was let
    /// through, or `None` if this one has to be suppressed as well.
    pub(crate) fn admit(&mut self, now: Instant) -> Option<u64> {
        if let Some(last_refill) = self.last_refill.replace(now) {
            let elapsed = now.saturating_duration_since(last_refill).as_secs_f64();
            self.available = (self.available + elapsed * self.per_second).min(self.capacity);
        }
        if self.available < 1.0 {
            self.suppressed += 1;
            return None;
        }
        self.available -= 1.0;
        Some(mem::take(&mut self.suppressed))
    }
}

/// Log a message that a guest can trigger at will: 20 at once, then one per second. Each place
/// that uses this has a budget of its own, so one flood does not hide the messages of another.
macro_rules! log_ratelimited {
    ($level:expr, $($arg:tt)+) => {{
        static BUDGET: std::sync::Mutex<$crate::log_budget::LogBudget> =
            std::sync::Mutex::new($crate::log_budget::LogBudget::new(20, 1));
        // A message that the filter drops must not use up the budget.
        if log::log_enabled!($level) {
            let admitted = BUDGET.lock().unwrap().admit(std::time::Instant::now());
            if let Some(suppressed) = admitted {
                if suppressed > 0 {
                    log::log!($level, "[{suppressed} messages like the next one suppressed]");
                }
                log::log!($level, $($arg)+);
            }
        }
    }};
}

macro_rules! warn_ratelimited {
    ($($arg:tt)+) => { log_ratelimited!(log::Level::Warn, $($arg)+) };
}

macro_rules! error_ratelimited {
    ($($arg:tt)+) => { log_ratelimited!(log::Level::Error, $($arg)+) };
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_flood_is_suppressed_and_counted() {
        let now = Instant::now();
        let mut budget = LogBudget::new(2, 1);
        assert_eq!(budget.admit(now), Some(0));
        assert_eq!(budget.admit(now), Some(0));
        for _ in 0..3 {
            assert_eq!(budget.admit(now), None);
        }

        let later = now + Duration::from_secs(1);
        assert_eq!(budget.admit(later), Some(3));
        assert_eq!(budget.admit(later), None);
        assert_eq!(budget.admit(later + Duration::from_secs(1)), Some(1));
    }

    #[test]
    fn the_budget_does_not_grow_past_its_capacity() {
        let now = Instant::now();
        let mut budget = LogBudget::new(2, 1);
        assert_eq!(budget.admit(now), Some(0));

        let later = now + Duration::from_secs(3600);
        assert_eq!(budget.admit(later), Some(0));
        assert_eq!(budget.admit(later), Some(0));
        assert_eq!(budget.admit(later), None);
    }

    #[test]
    fn frequent_requests_do_not_keep_the_budget_from_recovering() {
        let now = Instant::now();
        let mut budget = LogBudget::new(1, 1);
        assert_eq!(budget.admit(now), Some(0));

        let admitted = (1..=8)
            .filter(|i| budget.admit(now + Duration::from_millis(250 * i)).is_some())
            .count();
        assert_eq!(admitted, 2);
    }
}
