//! Correlation: turns "the BSSID changed" into a diagnosable finding.
//!
//! Purely functional and free of platform/UI dependencies → can be tested
//! with synthetic events before real sources exist.

use std::collections::VecDeque;

use crate::models::*;

#[derive(Clone, Debug, PartialEq)]
pub struct RoamingEvent {
    pub ts: TimestampMs,
    pub from: Bssid,
    pub to: Bssid,
    pub reason: Option<ReasonCode>,
    pub duration_ms: Option<u32>,
    pub retries_before: Option<u64>,
    pub rx_errors_before: Option<u64>,
    pub beacon_loss_before: Option<u64>,
    pub rssi_before: Option<i16>,
    /// What the roam was compared with: the median roam duration and the median RSSI of the
    /// last five minutes (`None` = no history yet). The anomalies are the cases where the roam
    /// is far from them.
    pub duration_baseline_ms: Option<f64>,
    pub rssi_baseline_dbm: Option<f64>,
    /// **Inference**, not a measurement: roam < 100 ms ⇒ probably Fast Transition,
    /// ≥ 200 ms ⇒ probably a full handshake, undecided in between.
    pub inferred_ft: Option<bool>,
    /// Fast Transition **proven** by the association exchange (`AssocFacts::ft`); `None` = the
    /// platform shows no exchange. Set by the monitor, which has the events.
    pub ft: Option<bool>,
    /// Reference to the active check (separate axis, separate CSV).
    pub probe_id: Option<u64>,
    pub finding: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Anomaly {
    pub ts: TimestampMs,
    pub metric: &'static str,
    pub value: f64,
    pub baseline: f64,
    pub text: String,
}

pub struct CorrelatorConfig {
    /// Window width before the event (default 10 s).
    pub window_ms: i64,
    /// Baseline window (default 5 min).
    pub baseline_ms: i64,
    /// Roam duration anomaly: > factor × median.
    pub roam_duration_factor: f64,
    /// Lower bound, so that 20 ms vs. 70 ms is not an anomaly.
    pub roam_duration_min_ms: f64,
    /// RSSI drop relative to the median (dB).
    pub rssi_drop_db: f64,
}

impl Default for CorrelatorConfig {
    fn default() -> Self {
        Self {
            window_ms: 10_000,
            baseline_ms: 5 * 60_000,
            roam_duration_factor: 3.0,
            roam_duration_min_ms: 300.0,
            rssi_drop_db: 15.0,
        }
    }
}

pub struct Correlator {
    cfg: CorrelatorConfig,
    stats: VecDeque<(TimestampMs, LinkStats)>,
    /// Times of the beacon-loss events (the counter stays 0 on some drivers).
    beacon_events: VecDeque<TimestampMs>,
    rssi: VecDeque<(TimestampMs, i16)>,
    roam_durations: VecDeque<(TimestampMs, u32)>,
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    let m = v.len() / 2;
    Some(if v.len().is_multiple_of(2) {
        (v[m - 1] + v[m]) / 2.0
    } else {
        v[m]
    })
}

/// How much a counter grew over `vals` (the readings that have it, oldest first). A counter that
/// went back anywhere is followed only from there on: the station counters of Linux start again
/// with every association, so two roams inside the window do it, and what was counted before the
/// restart is gone. A difference across the restart would read 0 – "no retries" – for a window
/// that had some. Fewer than two readings after the last restart show no change at all: `None`,
/// not 0.
fn counter_change(vals: &[u64]) -> Option<u64> {
    let from = vals
        .windows(2)
        .rposition(|w| matches!(w, [a, b] if b < a))
        .map_or(0, |i| i + 1);
    let run = vals.get(from..)?;
    if run.len() < 2 {
        return None;
    }
    run.last()?.checked_sub(*run.first()?)
}

impl Correlator {
    pub fn new(cfg: CorrelatorConfig) -> Self {
        Self {
            cfg,
            stats: VecDeque::new(),
            beacon_events: VecDeque::new(),
            rssi: VecDeque::new(),
            roam_durations: VecDeque::new(),
        }
    }

    fn trim(&mut self, now: TimestampMs) {
        let keep = self.cfg.baseline_ms.max(self.cfg.window_ms);
        while self.stats.front().is_some_and(|(t, _)| now - t > keep) {
            self.stats.pop_front();
        }
        while self.beacon_events.front().is_some_and(|t| now - t > keep) {
            self.beacon_events.pop_front();
        }
        while self.rssi.front().is_some_and(|(t, _)| now - t > keep) {
            self.rssi.pop_front();
        }
        while self
            .roam_durations
            .front()
            .is_some_and(|(t, _)| now - t > keep)
        {
            self.roam_durations.pop_front();
        }
    }

    pub fn on_sample(&mut self, ts: TimestampMs, rssi_dbm: Option<i16>, stats: LinkStats) {
        self.stats.push_back((ts, stats));
        if let Some(r) = rssi_dbm {
            self.rssi.push_back((ts, r));
        }
        self.trim(ts);
    }

    /// A beacon-loss event. Some drivers send the event but never move the `beacon_loss`
    /// counter, so the roam counts both.
    pub fn on_beacon_loss(&mut self, ts: TimestampMs) {
        self.beacon_events.push_back(ts);
        self.trim(ts);
    }

    /// Median RSSI over the baseline window.
    pub fn rssi_baseline(&self) -> Option<f64> {
        median(self.rssi.iter().map(|(_, r)| *r as f64).collect())
    }

    /// Creates the enriched roaming event. The counters and the RSSI cover only what was read
    /// *before* `ts`: a sample taken at `ts` or later is the first one after the roam (a roam that
    /// polling reconstructs from the BSSID change is stamped with the time of the sample that
    /// shows it), so the order of this call and `on_sample` does not matter.
    pub fn on_roam(
        &mut self,
        ts: TimestampMs,
        from: Bssid,
        to: Bssid,
        reason: Option<ReasonCode>,
        duration_ms: Option<u32>,
    ) -> (RoamingEvent, Vec<Anomaly>) {
        let win: Vec<&(TimestampMs, LinkStats)> = self
            .stats
            .iter()
            .filter(|(t, _)| *t >= ts - self.cfg.window_ms && *t < ts)
            .collect();
        // A counter's change over the window: first to last sample that has the counter at all
        // (after its last restart, see `counter_change`). The last sample before a roam often has
        // none (the station is already gone), which must not hide what the samples before it show.
        let d = |f: fn(&LinkStats) -> Option<u64>| {
            let vals: Vec<u64> = win.iter().filter_map(|e| f(&e.1)).collect();
            counter_change(&vals)
        };
        let retries = d(|s| s.retries);
        let rx_err = d(|s| s.rx_errors);
        let beacon_events = self
            .beacon_events
            .iter()
            .filter(|t| **t >= ts - self.cfg.window_ms && **t <= ts)
            .count() as u64;
        let beacon = match d(|s| s.beacon_loss) {
            Some(n) => Some(n.max(beacon_events)),
            None => (beacon_events > 0).then_some(beacon_events),
        };
        let rssi_before = self
            .rssi
            .iter()
            .rev()
            .find(|(t, _)| *t < ts)
            .map(|(_, r)| *r);

        let inferred_ft = duration_ms.and_then(|ms| match ms {
            0..100 => Some(true),
            200.. => Some(false),
            _ => None, // 100–199 ms: deliberately undecided
        });

        let finding = Self::finding_text(retries, rx_err, beacon, rssi_before, duration_ms);

        // Anomalies (B4) – check before recording the current duration.
        let mut anomalies = Vec::new();
        let hist: Vec<f64> = self.roam_durations.iter().map(|(_, d)| *d as f64).collect();
        let duration_baseline_ms = median(hist);
        if let Some(ms) = duration_ms {
            if let Some(med) = duration_baseline_ms {
                let limit =
                    (med * self.cfg.roam_duration_factor).max(self.cfg.roam_duration_min_ms);
                if ms as f64 > limit {
                    anomalies.push(Anomaly {
                        ts,
                        metric: "roam_duration_ms",
                        value: ms as f64,
                        baseline: med,
                        text: format!("Roam took {ms} ms (median {med:.0} ms)"),
                    });
                }
            }
            self.roam_durations.push_back((ts, ms));
        }
        let rssi_baseline_dbm = self.rssi_baseline();
        if let (Some(r), Some(base)) = (rssi_before, rssi_baseline_dbm)
            && base - r as f64 >= self.cfg.rssi_drop_db
        {
            anomalies.push(Anomaly {
                ts,
                metric: "rssi_dbm",
                value: r as f64,
                baseline: base,
                text: format!("RSSI before roam {r} dBm, median {base:.0} dBm"),
            });
        }

        (
            RoamingEvent {
                ts,
                from,
                to,
                reason,
                duration_ms,
                retries_before: retries,
                rx_errors_before: rx_err,
                beacon_loss_before: beacon,
                rssi_before,
                duration_baseline_ms,
                rssi_baseline_dbm,
                inferred_ft,
                ft: None,
                probe_id: None,
                finding,
            },
            anomalies,
        )
    }

    fn finding_text(
        retries: Option<u64>,
        rx_err: Option<u64>,
        beacon: Option<u64>,
        rssi: Option<i16>,
        dur: Option<u32>,
    ) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(r) = retries {
            parts.push(format!("{r} retries"));
        }
        if let Some(e) = rx_err {
            parts.push(format!("{e} rx_errors"));
        }
        let mut s = if parts.is_empty() {
            "Roam without counter data available".to_string()
        } else {
            format!("Roam preceded by {}", parts.join(" and "))
        };
        match beacon {
            Some(0) => s.push_str(", no beacon loss before"),
            Some(n) => s.push_str(&format!(", {n}× beacon loss before")),
            None => {}
        }
        if let Some(r) = rssi {
            s.push_str(&format!(", RSSI {r} dBm"));
        }
        if let Some(d) = dur {
            s.push_str(&format!(", duration {d} ms"));
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Bssid = Bssid([0, 0, 0, 0, 0, 1]);
    const B: Bssid = Bssid([0, 0, 0, 0, 0, 2]);

    fn stats(retries: u64, rx_err: u64, beacon: u64) -> LinkStats {
        LinkStats {
            retries: Some(retries),
            rx_errors: Some(rx_err),
            beacon_loss: Some(beacon),
            ..Default::default()
        }
    }

    #[test]
    fn deltas_nur_im_fenster() {
        let mut c = Correlator::new(CorrelatorConfig::default());
        c.on_sample(0, Some(-60), stats(100, 10, 0)); // outside ±10 s
        c.on_sample(20_000, Some(-70), stats(110, 10, 0));
        c.on_sample(29_000, Some(-78), stats(114, 12, 0));
        let (ev, _) = c.on_roam(30_000, A, B, None, Some(80));
        assert_eq!(ev.retries_before, Some(4));
        assert_eq!(ev.rx_errors_before, Some(2));
        assert_eq!(ev.beacon_loss_before, Some(0));
        assert_eq!(ev.rssi_before, Some(-78));
        assert!(ev.finding.contains("4 retries and 2 rx_errors"));
        assert!(ev.finding.contains("no beacon loss"));
    }

    #[test]
    fn a_last_sample_without_counters_does_not_hide_the_ones_before() {
        // Seen on a real adapter: the sample taken after the station was gone has no
        // station counters, the burst of retries is in the ones before.
        let mut c = Correlator::new(CorrelatorConfig::default());
        c.on_sample(20_000, Some(-46), stats(60, 0, 0));
        c.on_sample(26_000, Some(-46), stats(60, 0, 0));
        c.on_sample(28_000, Some(-46), stats(153, 0, 0));
        c.on_sample(
            28_500,
            Some(-49),
            LinkStats {
                rx_errors: Some(0),
                ..Default::default()
            },
        );
        let (ev, _) = c.on_roam(30_000, A, B, None, None);
        assert_eq!(ev.retries_before, Some(93));
        assert_eq!(ev.rx_errors_before, Some(0));
        assert_eq!(ev.beacon_loss_before, Some(0));
        assert_eq!(ev.rssi_before, Some(-49));
        assert!(
            ev.finding
                .starts_with("Roam preceded by 93 retries and 0 rx_errors")
        );
    }

    #[test]
    fn beacon_loss_events_count_when_the_counter_does_not_move() {
        let mut c = Correlator::new(CorrelatorConfig::default());
        c.on_sample(20_000, Some(-46), stats(60, 0, 0));
        c.on_sample(28_000, Some(-46), stats(153, 0, 0));
        for t in [27_000, 27_100, 27_200] {
            c.on_beacon_loss(t);
        }
        c.on_beacon_loss(5_000); // before the window
        let (ev, _) = c.on_roam(30_000, A, B, None, None);
        assert_eq!(ev.beacon_loss_before, Some(3));
        assert!(ev.finding.contains("3× beacon loss before"));
        // a counter that counts more than the events wins: it is the same thing, not a sum
        let mut c = Correlator::new(CorrelatorConfig::default());
        c.on_sample(20_000, Some(-46), stats(1, 0, 2));
        c.on_sample(28_000, Some(-46), stats(2, 0, 9));
        c.on_beacon_loss(27_000);
        assert_eq!(
            c.on_roam(30_000, A, B, None, None).0.beacon_loss_before,
            Some(7)
        );
        // a platform without the counter: the events are all there is, none means unknown
        let mut c = Correlator::new(CorrelatorConfig::default());
        c.on_sample(28_000, Some(-46), LinkStats::default());
        assert_eq!(
            c.on_roam(30_000, A, B, None, None).0.beacon_loss_before,
            None
        );
        c.on_beacon_loss(29_000);
        assert_eq!(
            c.on_roam(30_000, A, B, None, None).0.beacon_loss_before,
            Some(1)
        );
    }

    #[test]
    fn a_counter_is_followed_from_its_last_restart() {
        assert_eq!(counter_change(&[]), None);
        assert_eq!(counter_change(&[5]), None); // one reading is no change
        assert_eq!(counter_change(&[7, 7]), Some(0)); // standing still is a change of 0
        assert_eq!(counter_change(&[1, 2, 5]), Some(4));
        assert_eq!(counter_change(&[500, 520, 4, 9]), Some(5)); // restarted once
        assert_eq!(counter_change(&[10, 4, 9, 2, 3]), Some(1)); // restarted twice
        assert_eq!(counter_change(&[500, 520, 4]), None); // one reading after the restart
        assert_eq!(counter_change(&[10, 20, 3]), None);
        assert_eq!(counter_change(&[10, 4, 9, 2]), None);
    }

    #[test]
    fn a_counter_that_restarted_inside_the_window_does_not_read_as_no_retries() {
        // Linux: the station counters start again with every association, two roams within
        // 10 s leave samples of both in the window.
        let mut c = Correlator::new(CorrelatorConfig::default());
        c.on_sample(21_000, Some(-60), stats(500, 3, 1));
        c.on_sample(24_000, Some(-60), stats(520, 3, 1));
        c.on_sample(27_000, Some(-60), stats(4, 0, 0)); // the new association
        c.on_sample(29_000, Some(-60), stats(9, 0, 0));
        let (ev, _) = c.on_roam(30_000, A, B, None, None);
        assert_eq!(ev.retries_before, Some(5));
        assert_eq!(ev.rx_errors_before, Some(0));
        assert_eq!(ev.beacon_loss_before, Some(0));
        assert!(
            ev.finding
                .starts_with("Roam preceded by 5 retries and 0 rx_errors")
        );

        // one reading since the restart is not enough to say anything: unknown, not 0
        let mut c = Correlator::new(CorrelatorConfig::default());
        c.on_sample(24_000, Some(-60), stats(520, 3, 1));
        c.on_sample(29_000, Some(-60), stats(4, 0, 0));
        let (ev, _) = c.on_roam(30_000, A, B, None, None);
        assert_eq!(ev.retries_before, None);
        assert_eq!(ev.rx_errors_before, None);
        assert_eq!(ev.beacon_loss_before, None);
        assert_eq!(
            ev.finding,
            "Roam without counter data available, RSSI -60 dBm"
        );
    }

    #[test]
    fn a_sample_taken_at_the_time_of_the_roam_is_not_before_it() {
        // Without an event source the roam is found on the sample that shows the new AP, and
        // is stamped with that sample's time; its counters have started again.
        let before = |c: &mut Correlator| {
            c.on_sample(21_000, Some(-70), stats(100, 0, 0));
            c.on_sample(29_500, Some(-75), stats(160, 0, 0));
        };
        let mut c = Correlator::new(CorrelatorConfig::default());
        before(&mut c);
        c.on_sample(30_000, Some(-48), stats(2, 0, 0)); // already the new AP
        let (ev, _) = c.on_roam(30_000, A, B, None, None);
        assert_eq!(ev.retries_before, Some(60));
        assert_eq!(ev.rssi_before, Some(-75));
        // the same with the call the other way round
        let mut c = Correlator::new(CorrelatorConfig::default());
        before(&mut c);
        let (ev2, _) = c.on_roam(30_000, A, B, None, None);
        assert_eq!((ev2.retries_before, ev2.rssi_before), (Some(60), Some(-75)));
    }

    #[test]
    fn fehlende_zaehler_bleiben_none() {
        let mut c = Correlator::new(CorrelatorConfig::default());
        c.on_sample(1_000, Some(-60), LinkStats::default()); // Android-like
        c.on_sample(9_000, Some(-61), LinkStats::default());
        let (ev, _) = c.on_roam(10_000, A, B, None, Some(500));
        assert_eq!(ev.retries_before, None);
        assert_eq!(ev.beacon_loss_before, None);
        assert!(
            ev.finding
                .starts_with("Roam without counter data available")
        );
    }

    #[test]
    fn ft_inferenz_schwellen() {
        let mut c = Correlator::new(CorrelatorConfig::default());
        assert_eq!(c.on_roam(1, A, B, None, Some(60)).0.inferred_ft, Some(true));
        assert_eq!(c.on_roam(2, A, B, None, Some(150)).0.inferred_ft, None);
        assert_eq!(
            c.on_roam(3, A, B, None, Some(450)).0.inferred_ft,
            Some(false)
        );
        assert_eq!(c.on_roam(4, A, B, None, None).0.inferred_ft, None);
    }

    #[test]
    fn roam_dauer_anomalie_gegen_baseline() {
        let mut c = Correlator::new(CorrelatorConfig::default());
        for i in 0..5 {
            let (_, an) = c.on_roam(i * 1000, A, B, None, Some(80));
            assert!(an.is_empty());
        }
        let (ev, an) = c.on_roam(10_000, A, B, None, Some(1800));
        assert_eq!(an.len(), 1);
        assert_eq!(an[0].metric, "roam_duration_ms");
        // what it was compared with is part of the roam, anomaly or not
        assert_eq!(ev.duration_baseline_ms, Some(80.0));
        assert_eq!(an[0].baseline, 80.0);
        // the next roam is compared with the history that now contains the slow one
        let (ev, an) = c.on_roam(11_000, A, B, None, Some(80));
        assert!(an.is_empty());
        assert_eq!(ev.duration_baseline_ms, Some(80.0));
    }

    #[test]
    fn the_baselines_are_there_without_an_anomaly_and_empty_without_history() {
        let mut c = Correlator::new(CorrelatorConfig::default());
        // the first roam has nothing to be compared with
        let (ev, _) = c.on_roam(1_000, A, B, None, Some(90));
        assert_eq!(
            (ev.duration_baseline_ms, ev.rssi_baseline_dbm),
            (None, None)
        );
        for i in 0..4 {
            c.on_sample(2_000 + i * 500, Some(-60), LinkStats::default());
        }
        let (ev, an) = c.on_roam(5_000, A, B, None, Some(95));
        assert!(an.is_empty());
        assert_eq!(ev.duration_baseline_ms, Some(90.0));
        assert_eq!(ev.rssi_baseline_dbm, Some(-60.0));
        // a roam without a duration still has the RSSI baseline
        let (ev, _) = c.on_roam(6_000, A, B, None, None);
        assert_eq!(ev.rssi_baseline_dbm, Some(-60.0));
    }

    #[test]
    fn rssi_einbruch_ist_anomalie() {
        let mut c = Correlator::new(CorrelatorConfig::default());
        for i in 0..10 {
            c.on_sample(i * 1000, Some(-55), LinkStats::default());
        }
        c.on_sample(10_000, Some(-80), LinkStats::default());
        let (_, an) = c.on_roam(10_500, A, B, None, None);
        assert!(an.iter().any(|a| a.metric == "rssi_dbm"));
    }
}
