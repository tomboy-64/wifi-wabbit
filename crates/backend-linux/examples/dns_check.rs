//! Diagnostic without the GUI: does passive DNS timing work for *this* binary on *this* interface?
//!
//! ```text
//! cargo build -p wifi-wabbit-backend-linux --example dns_check
//! sudo setcap cap_net_raw+ep target/debug/examples/dns_check     # optional
//! target/debug/examples/dns_check wlan0
//! ```
//! Prints what `early_init` did (socket opened? capability dropped?) and, for ten seconds, the
//! values the counters card would show. Cause a lookup meanwhile (`getent hosts example.com`).

use std::time::Duration;

use wifi_wabbit_backend_linux::{caps, early_init, perf::Perf};
use wifi_wabbit_core::traits::PerformanceSource;

fn main() {
    let iface = std::env::args().nth(1).unwrap_or_else(|| "lo".into());
    let net_raw = |when: &str| {
        println!(
            "CAP_NET_RAW effective {when}: {:?}",
            caps::effective(caps::CAP_NET_RAW).ok()
        )
    };
    net_raw("at start");
    println!("early_init: {:?}", early_init());
    net_raw("after early_init");
    let perf = Perf::new();
    for _ in 0..10 {
        match perf.sample(&iface) {
            Ok(s) => println!(
                "dns: {:?} ms from {:?} answers | setup offer: {} | {}",
                s.dns_latency_ms,
                s.dns_samples,
                s.dns_setup.is_some(),
                s.dns_note
                    .as_deref()
                    .unwrap_or("-")
                    .lines()
                    .next()
                    .unwrap_or("")
            ),
            Err(e) => println!("error: {e}"),
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}
