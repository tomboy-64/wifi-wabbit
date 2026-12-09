//! The one-time setup offered by a platform (Linux: grant CAP_NET_RAW) runs on request,
//! off the UI and monitor loop, one at a time, and reports back.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use wifi_wabbit_backend_sim::{Profile, SimBackend};
use wifi_wabbit_core::models::{PerformanceSample, SetupOffer};
use wifi_wabbit_core::monitor::{Monitor, SetupStatus};
use wifi_wabbit_core::traits::{BResult, PerformanceSource};

struct FakePerf {
    calls: AtomicUsize,
    result: Result<String, String>,
}

impl PerformanceSource for FakePerf {
    fn sample(&self, _iface: &str) -> BResult<PerformanceSample> {
        Ok(PerformanceSample {
            dns_note: Some("needs CAP_NET_RAW".into()),
            dns_setup: Some(SetupOffer::Apply {
                label: "Enable DNS measurement".into(),
                detail: "asks for a password".into(),
            }),
            ..Default::default()
        })
    }

    fn run_setup(&self) -> Result<String, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(1500)); // the person typing a password (longer than a poll tick)
        self.result.clone()
    }
}

fn spawn(result: Result<String, String>) -> (Monitor, Arc<FakePerf>) {
    let fake = Arc::new(FakePerf {
        calls: AtomicUsize::new(0),
        result,
    });
    let mut src = SimBackend::new(Profile::Desktop).sources();
    src.performance = fake.clone();
    let dir = std::env::temp_dir().join(format!(
        "wabbit-setup-test-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    (Monitor::spawn(src, dir, Arc::new(|| {})), fake)
}

fn wait_for(timeout: Duration, mut f: impl FnMut() -> bool) -> bool {
    let t0 = Instant::now();
    while t0.elapsed() < timeout {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
fn offer_reaches_the_ui_and_a_click_runs_the_setup_once() {
    let (mon, fake) = spawn(Ok("cap_net_raw is now set".into()));
    assert!(
        wait_for(Duration::from_secs(10), || mon
            .state
            .lock()
            .unwrap()
            .perf
            .dns_setup
            .is_some()),
        "offer never arrived"
    );
    assert_eq!(mon.state.lock().unwrap().setup, SetupStatus::Idle);

    mon.settings.lock().unwrap().setup_now = true;
    assert!(
        wait_for(Duration::from_secs(5), || mon.state.lock().unwrap().setup
            == SetupStatus::Running),
        "never started"
    );
    // A second click while it is running must not start a second one (two password dialogs).
    mon.settings.lock().unwrap().setup_now = true;
    assert!(
        wait_for(Duration::from_secs(10), || matches!(
            mon.state.lock().unwrap().setup,
            SetupStatus::Done(_)
        )),
        "never finished"
    );
    std::thread::sleep(Duration::from_millis(1200)); // the worker has seen the second request by now
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    assert!(
        !mon.settings.lock().unwrap().setup_now,
        "the worker clears the request"
    );

    let st = mon.state.lock().unwrap();
    assert_eq!(st.setup, SetupStatus::Done("cap_net_raw is now set".into()));
    assert!(
        st.log
            .iter()
            .any(|l| l.text == "Setup done: cap_net_raw is now set"),
        "{:?}",
        st.log
    );
}

#[test]
fn a_refused_setup_shows_its_reason() {
    let (mon, _fake) = spawn(Err("The authentication dialog was dismissed".into()));
    assert!(wait_for(Duration::from_secs(10), || mon
        .state
        .lock()
        .unwrap()
        .perf
        .dns_setup
        .is_some()));
    mon.settings.lock().unwrap().setup_now = true;
    assert!(wait_for(Duration::from_secs(10), || matches!(
        mon.state.lock().unwrap().setup,
        SetupStatus::Failed(_)
    )));
    let st = mon.state.lock().unwrap();
    assert_eq!(
        st.setup,
        SetupStatus::Failed("The authentication dialog was dismissed".into())
    );
    assert!(
        st.log.iter().any(|l| l
            .text
            .starts_with("Setup failed: The authentication dialog")),
        "{:?}",
        st.log
    );
}

#[test]
fn platforms_without_a_setup_say_so_instead_of_pretending() {
    let sim = SimBackend::new(Profile::Desktop).sources();
    assert!(
        sim.performance
            .run_setup()
            .unwrap_err()
            .contains("no setup")
    );
    assert_eq!(sim.performance.sample("wlan0").unwrap().dns_setup, None);
}
