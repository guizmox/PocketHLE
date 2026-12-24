//! Timing decisions independent of the native event loop.
use std::time::{Duration, Instant};

pub(super) struct Repaint {
    pub(super) frame_driven: bool,
    pub(super) fallback: Duration,
}

pub(super) fn repaint(running: bool, connected: bool) -> Repaint {
    // Image arrival wakes the host immediately. During transitions poll more
    // often until both the screen and the frame receiver agree.
    let delay = match (running, connected) {
        (true, true) => 100,
        (false, false) => 250,
        _ => 16,
    };
    Repaint {
        frame_driven: running && connected,
        fallback: Duration::from_millis(delay),
    }
}

/// Discard hidden notices so they cannot reappear in a later session.
pub(super) fn visible_notice(
    notice: &mut Option<(String, Instant)>,
    allowed: bool,
    now: Instant,
) -> Option<&str> {
    if !allowed || notice.as_ref().is_some_and(|(_, expires)| now >= *expires) {
        *notice = None;
    }
    notice.as_ref().map(|(message, _)| message.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_connected_game_uses_image_wakeups() {
        for (running, connected, driven, ms) in [
            (false, false, false, 250),
            (false, true, false, 16),
            (true, false, false, 16),
            (true, true, true, 100),
        ] {
            let plan = repaint(running, connected);
            assert_eq!(plan.frame_driven, driven);
            assert_eq!(plan.fallback, Duration::from_millis(ms));
        }
    }

    #[test]
    fn notice_expires_at_the_exact_deadline() {
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut notice = Some(("held".to_owned(), deadline));
        assert_eq!(
            visible_notice(&mut notice, true, deadline - Duration::from_nanos(1)),
            Some("held")
        );
        assert_eq!(visible_notice(&mut notice, true, deadline), None);
        assert!(notice.is_none());
    }

    #[test]
    fn leaving_the_game_permanently_clears_the_gps_notice() {
        let now = Instant::now();
        let mut gps = Some(("GPS".to_owned(), now + Duration::from_secs(1)));
        assert_eq!(visible_notice(&mut gps, false, now), None);
        assert_eq!(visible_notice(&mut gps, true, now), None);
    }
}
