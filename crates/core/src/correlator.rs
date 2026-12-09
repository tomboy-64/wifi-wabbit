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
    /// **Inference**, not a measurement: roam < 100 ms ⇒ probably Fast Transition,
    /// ≥ 200 ms ⇒ probably a full handshake, undecided in between.
    pub inferred_ft: Option<bool>,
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
    rssi: VecDeque<(TimestampMs, i16)>,
    roam_durations: VecDeque<(TimestampMs, u32)>,
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let m = v.len() / 2;
    Some(if v.len().is_multiple_of(2) {
        (v[m - 1] + v[m]) / 2.0
    } else {
        v[m]
    })
}

fn delta(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    Some(b?.saturating_sub(a?)) // counter reset ⇒ 0 instead of underflow
}

impl Correlator {
    pub fn new(cfg: CorrelatorConfig) -> Self {
        Self {
            cfg,
            stats: VecDeque::new(),
            rssi: VecDeque::new(),
            roam_durations: VecDeque::new(),
        }
    }

    fn trim(&mut self, now: TimestampMs) {
        let keep = self.cfg.baseline_ms.max(self.cfg.window_ms);
        while self.stats.front().is_some_and(|(t, _)| now - t > keep) {
            self.stats.pop_front();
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

    /// Median RSSI over the baseline window.
    pub fn rssi_baseline(&self) -> Option<f64> {
        median(self.rssi.iter().map(|(_, r)| *r as f64).collect())
    }

    /// Creates the enriched roaming event. Must be called **before** `on_sample`
    /// for the point in time after the roam, so that the deltas cover only
    /// the time *before* the switch.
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
            .filter(|(t, _)| *t >= ts - self.cfg.window_ms && *t <= ts)
            .collect();
        let (first, last) = (win.first().map(|x| x.1), win.last().map(|x| x.1));
        let d = |f: fn(&LinkStats) -> Option<u64>| match (first, last) {
            (Some(a), Some(b)) => delta(f(&a), f(&b)),
            _ => None,
        };
        let retries = d(|s| s.retries);
        let rx_err = d(|s| s.rx_errors);
        let beacon = d(|s| s.beacon_loss);
        let rssi_before = self
            .rssi
            .iter()
            .rev()
            .find(|(t, _)| *t <= ts)
            .map(|(_, r)| *r);

        let inferred_ft = duration_ms.and_then(|ms| match ms {
            0..100 => Some(true),
            200.. => Some(false),
            _ => None, // 100–199 ms: deliberately undecided
        });

        let finding = Self::finding_text(retries, rx_err, beacon, rssi_before, duration_ms);

        // Anomalies (B4) – check before recording the current duration.
        let mut anomalies = Vec::new();
        if let Some(ms) = duration_ms {
            let hist: Vec<f64> = self.roam_durations.iter().map(|(_, d)| *d as f64).collect();
            if let Some(med) = median(hist) {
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
        if let (Some(r), Some(base)) = (rssi_before, self.rssi_baseline())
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
                inferred_ft,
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
        let (_, an) = c.on_roam(10_000, A, B, None, Some(1800));
        assert_eq!(an.len(), 1);
        assert_eq!(an[0].metric, "roam_duration_ms");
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
