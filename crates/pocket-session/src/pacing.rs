//! Frame publication timing shared by the desktop and Android runners.
use std::time::{Duration, Instant};

/// Return the most recent due slot, or None when a frame is still early.
/// The caller selects the interval. An absent or zero interval is uncapped.
pub fn presentation_phase(
    last: Option<Instant>,
    now: Instant,
    interval: Option<Duration>,
) -> Option<Instant> {
    let Some(interval) = interval.filter(|period| !period.is_zero()) else {
        return Some(now);
    };
    let Some(last) = last else {
        return Some(now);
    };
    let elapsed = now.saturating_duration_since(last);
    if elapsed < interval {
        return None;
    }
    // Preserve phase without generating catch-up bursts after a pause.
    let remainder = Duration::from_nanos((elapsed.as_nanos() % interval.as_nanos()) as u64);
    Some(now - remainder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishes_at_the_exact_boundary_for_both_frontend_rates() {
        let start = Instant::now();
        for period in [
            Duration::from_millis(16),
            Duration::from_nanos(1_000_000_000 / 60),
            Duration::from_nanos(1_000_000_000 / 120),
        ] {
            let due = start + period;
            let tick = Duration::from_nanos(1);
            assert_eq!(presentation_phase(None, start, Some(period)), Some(start));
            assert_eq!(
                presentation_phase(Some(start), due - tick, Some(period)),
                None
            );
            assert_eq!(
                presentation_phase(Some(start), due, Some(period)),
                Some(due)
            );
            let late = start + period * 100 + tick;
            let slot = presentation_phase(Some(start), late, Some(period));
            assert_eq!(slot, Some(late - tick));
            assert_eq!(presentation_phase(slot, late, Some(period)), None);
        }
    }

    #[test]
    fn a_stale_timestamp_cannot_rewind_a_paced_clock() {
        let now = Instant::now();
        let period = Duration::from_millis(16);
        assert_eq!(
            presentation_phase(Some(now + period), now, Some(period)),
            None
        );
    }

    #[test]
    fn uncapped_publication_does_not_wait_for_the_clock() {
        let now = Instant::now();
        for interval in [None, Some(Duration::ZERO)] {
            assert_eq!(presentation_phase(Some(now), now, interval), Some(now));
        }
    }
}
