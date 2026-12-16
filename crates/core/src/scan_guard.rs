//! When "Scan now!" may be pressed again.
//!
//! A platform limits how often an app may ask for a scan (see [`ScanLimit`]); the program cannot
//! ask the platform how much of the limit is left, so it counts the requests it made itself. After
//! a request that makes the next one wait – or one that the platform refused – the button is greyed
//! out until the wait is over **plus [`GRACE_MS`]**: the platform's own counting is not ours (other
//! apps scan too, the system scans on its own), and a press that is refused anyway only teaches
//! the person to press again.

use crate::models::TimestampMs;
use crate::traits::ScanLimit;

/// How long the button stays greyed out after the wait the platform's limit calls for.
pub const GRACE_MS: i64 = 3_000;

/// The requests the platform took, and until when the button is greyed out.
#[derive(Debug)]
pub struct ScanGuard {
    limit: ScanLimit,
    /// The requests that count against the limit, oldest first.
    taken: Vec<TimestampMs>,
    /// The button is greyed out until then (0 = not).
    until: TimestampMs,
}

fn ms(d: std::time::Duration) -> i64 {
    i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
}

impl ScanGuard {
    pub fn new(limit: ScanLimit) -> ScanGuard {
        ScanGuard {
            limit,
            taken: Vec::new(),
            until: 0,
        }
    }

    /// How long the platform makes the next request wait, by the requests counted so far
    /// (0 = it takes one now).
    fn model_wait(&self, now: TimestampMs) -> i64 {
        match self.limit {
            ScanLimit::None => 0,
            ScanLimit::Pause(p) => self.taken.last().map_or(0, |t| (t + ms(p) - now).max(0)),
            ScanLimit::Window { count, span } => {
                let span = ms(span);
                let recent: Vec<_> = self.taken.iter().filter(|t| now - **t < span).collect();
                let count = usize::try_from(count).unwrap_or(usize::MAX).max(1);
                if recent.len() < count {
                    0
                } else {
                    // the request that has to leave the window first to make room for one more
                    (recent[recent.len() - count] + span - now).max(0)
                }
            }
        }
    }

    /// The platform took a request.
    pub fn taken(&mut self, now: TimestampMs) {
        self.taken.push(now);
        // only what can still count is kept
        let keep = match self.limit {
            ScanLimit::None => 0,
            ScanLimit::Pause(_) => 1,
            ScanLimit::Window { span, .. } => {
                let span = ms(span);
                self.taken.retain(|t| now - *t < span);
                self.taken.len()
            }
        };
        let excess = self.taken.len().saturating_sub(keep);
        self.taken.drain(..excess);
        let wait = self.model_wait(now);
        self.until = if wait > 0 { now + wait + GRACE_MS } else { 0 };
    }

    /// The platform refused a request. The wait is what the count says; when the count says the
    /// platform should have taken it, the platform knows better (another app scanned, the system
    /// did, NetworkManager's own timer ran) and one period of the limit is waited out.
    pub fn refused(&mut self, now: TimestampMs) {
        let model = self.model_wait(now);
        let wait = match self.limit {
            ScanLimit::None => return,
            _ if model > 0 => model,
            ScanLimit::Pause(p) => ms(p),
            ScanLimit::Window { count, span } => ms(span) / i64::from(count.max(1)),
        };
        self.until = now + wait + GRACE_MS;
    }

    /// Until when the button is greyed out, if it still is.
    pub fn blocked_until(&self, now: TimestampMs) -> Option<TimestampMs> {
        (self.until > now).then_some(self.until)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const T0: TimestampMs = 1_000_000;

    fn pause(s: u64) -> ScanGuard {
        ScanGuard::new(ScanLimit::Pause(Duration::from_secs(s)))
    }

    fn window() -> ScanGuard {
        ScanGuard::new(ScanLimit::Window {
            count: 4,
            span: Duration::from_secs(120),
        })
    }

    #[test]
    fn a_platform_without_a_limit_never_greys_the_button_out() {
        let mut g = ScanGuard::new(ScanLimit::None);
        g.taken(T0);
        g.refused(T0 + 10);
        assert_eq!(g.blocked_until(T0 + 20), None);
    }

    #[test]
    fn a_pause_greys_the_button_out_for_the_pause_and_the_grace() {
        let mut g = pause(10);
        assert_eq!(g.blocked_until(T0), None, "nothing pressed yet");
        g.taken(T0);
        assert_eq!(g.blocked_until(T0 + 1), Some(T0 + 13_000));
        assert_eq!(g.blocked_until(T0 + 12_999), Some(T0 + 13_000));
        assert_eq!(g.blocked_until(T0 + 13_000), None, "10 s and 3 s are over");
    }

    #[test]
    fn a_window_lets_the_burst_through_and_greys_out_with_the_last_request() {
        let mut g = window();
        for i in 0..3 {
            g.taken(T0 + i * 5_000);
            assert_eq!(g.blocked_until(T0 + i * 5_000), None, "request {}", i + 1);
        }
        g.taken(T0 + 15_000);
        // the first request (T0) leaves the window at T0 + 120 s; then 3 s more
        assert_eq!(g.blocked_until(T0 + 16_000), Some(T0 + 123_000));
        assert_eq!(g.blocked_until(T0 + 123_000), None);
    }

    #[test]
    fn the_window_moves_on_with_the_requests() {
        let mut g = window();
        for i in 0..4 {
            g.taken(T0 + i * 1_000);
        }
        // the first request has left the window, three are in it: one more fits, and then the
        // second of the burst is the one to wait for
        let later = T0 + 120_500;
        g.taken(later);
        assert_eq!(
            g.blocked_until(later + 1),
            Some(T0 + 1_000 + 120_000 + GRACE_MS)
        );
        // a window long over: everything is forgotten
        let mut h = window();
        for i in 0..4 {
            h.taken(T0 + i * 1_000);
        }
        h.taken(T0 + 200_000);
        assert_eq!(h.blocked_until(T0 + 200_001), None);
    }

    #[test]
    fn a_refusal_the_count_did_not_expect_waits_one_period() {
        let mut p = pause(10);
        p.refused(T0);
        assert_eq!(p.blocked_until(T0), Some(T0 + 13_000));
        let mut w = window();
        w.refused(T0);
        // 120 s / 4 requests = 30 s, and the grace
        assert_eq!(w.blocked_until(T0), Some(T0 + 33_000));
    }

    #[test]
    fn a_refusal_the_count_expected_waits_what_the_count_says() {
        let mut w = window();
        for i in 0..4 {
            w.taken(T0 + i * 1_000);
        }
        w.refused(T0 + 60_000);
        // as long as the count says: T0 leaves the window at T0 + 120 s, plus the grace
        assert_eq!(w.blocked_until(T0 + 60_000), Some(T0 + 123_000));
    }

    #[test]
    fn a_window_of_zero_requests_does_not_divide_by_zero() {
        let mut g = ScanGuard::new(ScanLimit::Window {
            count: 0,
            span: Duration::from_secs(120),
        });
        g.refused(T0);
        g.taken(T0);
        assert!(g.blocked_until(T0 + 1).is_some());
    }
}
