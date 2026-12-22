//! Rate limiting for log output whose volume the guest controls.

use std::mem;
use std::time::Instant;

/// A token bucket: `capacity` can be spent at once and is regained at `per_second`.
pub struct LogBudget {
    capacity: f64,
    per_second: f64,
    notice_cost: f64,
    available: f64,
    last_refill: Instant,
    suppressed: u64,
}

impl LogBudget {
    /// `notice_cost` is what it costs to log how many messages were suppressed.
    pub fn new(capacity: u32, per_second: u32, notice_cost: u32, now: Instant) -> Self {
        Self {
            capacity: capacity.into(),
            per_second: per_second.into(),
            notice_cost: notice_cost.into(),
            available: capacity.into(),
            last_refill: now,
            suppressed: 0,
        }
    }

    /// Spend `cost` on one message, and on the notice before it if messages were suppressed
    /// since the last one that fit. Returns their count, or `None` if this message has to be
    /// suppressed as well.
    pub fn spend(&mut self, cost: usize, now: Instant) -> Option<u64> {
        let elapsed = now.saturating_duration_since(self.last_refill);
        self.last_refill = now;
        self.available =
            (self.available + elapsed.as_secs_f64() * self.per_second).min(self.capacity);

        let mut cost = cost as f64;
        if self.suppressed > 0 {
            cost += self.notice_cost;
        }
        if cost > self.available {
            self.suppressed += 1;
            return None;
        }
        self.available -= cost;
        Some(mem::take(&mut self.suppressed))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn suppresses_what_exceeds_the_capacity() {
        let now = Instant::now();
        let mut budget = LogBudget::new(10, 1, 0, now);

        assert_eq!(budget.spend(6, now), Some(0));
        assert_eq!(budget.spend(5, now), None);
        assert_eq!(budget.spend(4, now), Some(1));
        assert_eq!(budget.spend(1, now), None);
    }

    #[test]
    fn recovers_at_the_refill_rate_and_reports_the_suppressed_count_once() {
        let start = Instant::now();
        let mut budget = LogBudget::new(10, 2, 0, start);
        assert_eq!(budget.spend(10, start), Some(0));

        assert_eq!(budget.spend(2, start + Duration::from_millis(250)), None);
        assert_eq!(budget.spend(2, start + Duration::from_millis(500)), None);
        assert_eq!(budget.spend(2, start + Duration::from_secs(1)), Some(2));
        assert_eq!(budget.spend(2, start + Duration::from_secs(2)), Some(0));
    }

    #[test]
    fn suppression_notice_has_to_fit_too() {
        let start = Instant::now();
        let mut budget = LogBudget::new(10, 1, 3, start);
        assert_eq!(budget.spend(10, start), Some(0));

        assert_eq!(budget.spend(1, start), None);
        assert_eq!(budget.spend(1, start + Duration::from_secs(3)), None);
        assert_eq!(budget.spend(1, start + Duration::from_secs(4)), Some(2));
        assert_eq!(budget.spend(1, start + Duration::from_secs(4)), None);
    }

    #[test]
    fn idle_time_does_not_accumulate_beyond_the_capacity() {
        let start = Instant::now();
        let mut budget = LogBudget::new(10, 2, 0, start);

        let later = start + Duration::from_secs(3600);
        assert_eq!(budget.spend(10, later), Some(0));
        assert_eq!(budget.spend(1, later), None);
    }
}
