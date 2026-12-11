//! The monitor and the helper for TCP statistics: the UI asks through the settings, the monitor
//! starts and stops the helper, shows what it is doing, and passes its readings on.
//!
//! The "helper process" here is a thread that connects to the loopback port like the real one
//! and measures with a fake – the transport, the authentication and the state machine are the
//! real ones.

use std::net::{Ipv4Addr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use wifi_wabbit_backend_sim::{Profile, SimBackend};
use wifi_wabbit_core::models::PerformanceSample;
use wifi_wabbit_core::monitor::Monitor;
use wifi_wabbit_core::tcp_helper::{self, LaunchError, TcpHelper, TcpHelperStatus};
use wifi_wabbit_core::traits::{BResult, PerformanceSource};

mod common;
use common::wait_for;

/// What the helper process measures: a round trip of 12.5 ms on whatever adapter.
struct Measures;
impl PerformanceSource for Measures {
    fn sample(&self, _iface: &str) -> BResult<PerformanceSample> {
        Ok(PerformanceSample {
            tcp_rtt_ms: Some(12.5),
            tcp_retrans_pct: Some(1.0),
            tcp_active: Some(3),
            tcp_note: None,
        })
    }
}

/// What the program has on Windows without administrator rights: no TCP values of its own, the
/// helper's when there are any.
struct ViaHelper(TcpHelper);
impl PerformanceSource for ViaHelper {
    fn sample(&self, iface: &str) -> BResult<PerformanceSample> {
        Ok(self.0.sample(iface).unwrap_or_else(|| PerformanceSample {
            tcp_note: Some("TCP statistics are off".into()),
            ..Default::default()
        }))
    }
    fn helper(&self) -> Option<&TcpHelper> {
        Some(&self.0)
    }
}

fn spawn(launcher: impl Fn(&str) -> Result<(), LaunchError> + Send + Sync + 'static) -> Monitor {
    let mut src = SimBackend::new(Profile::Desktop).sources();
    src.performance = Arc::new(ViaHelper(TcpHelper::new(launcher)));
    let dir = std::env::temp_dir().join(format!("wabbit-helper-{}", std::process::id()));
    Monitor::spawn(src, dir, Arc::new(|| {}))
}

fn real_helper(args: &str) -> Result<(), LaunchError> {
    let (port, token) = tcp_helper::parse_args(args.split(' ').map(String::from))
        .ok_or_else(|| LaunchError::Failed("arguments".into()))?;
    std::thread::spawn(move || {
        if let Ok(s) = TcpStream::connect((Ipv4Addr::LOCALHOST, port)) {
            let _ = tcp_helper::serve(s, &token, &Measures, Duration::from_millis(100));
        }
    });
    Ok(())
}

fn status(mon: &Monitor) -> TcpHelperStatus {
    mon.state.lock().unwrap().tcp_helper.clone()
}

#[test]
fn the_request_of_the_ui_starts_the_helper_and_its_readings_reach_the_state_until_it_is_stopped() {
    let mon = spawn(real_helper);
    // before: offered, nothing measured, and the reason is the platform's
    assert_eq!(status(&mon), TcpHelperStatus::Idle);

    mon.settings.lock().unwrap().tcp_helper_request = Some(true);
    let got = wait_for(Duration::from_secs(20), || {
        let st = mon.state.lock().unwrap();
        (st.tcp_helper == TcpHelperStatus::Active && st.perf.tcp_rtt_ms.is_some())
            .then(|| st.perf.clone())
    })
    .expect("the helper's readings do not arrive");
    assert_eq!(got.tcp_rtt_ms, Some(12.5));
    assert_eq!(got.tcp_retrans_pct, Some(1.0));
    assert_eq!(got.tcp_active, Some(3));
    // the request is taken, not repeated
    assert_eq!(mon.settings.lock().unwrap().tcp_helper_request, None);

    mon.settings.lock().unwrap().tcp_helper_request = Some(false);
    wait_for(Duration::from_secs(10), || {
        let st = mon.state.lock().unwrap();
        (st.tcp_helper == TcpHelperStatus::Idle && st.perf.tcp_rtt_ms.is_none()).then_some(())
    })
    .expect("stopping does not show");
}

#[test]
fn a_no_to_the_prompt_shows_and_the_next_try_can_succeed() {
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let a = asked.clone();
    let mon = spawn(move |args| {
        if a.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            Err(LaunchError::Cancelled)
        } else {
            real_helper(args)
        }
    });
    mon.settings.lock().unwrap().tcp_helper_request = Some(true);
    wait_for(Duration::from_secs(10), || {
        (status(&mon) == TcpHelperStatus::Declined).then_some(())
    })
    .expect("the no does not show");
    assert!(
        mon.state.lock().unwrap().perf.tcp_rtt_ms.is_none(),
        "nothing measured without the helper"
    );

    mon.settings.lock().unwrap().tcp_helper_request = Some(true);
    wait_for(Duration::from_secs(20), || {
        (status(&mon) == TcpHelperStatus::Active).then_some(())
    })
    .expect("the second try does not work");
}

#[test]
fn where_no_helper_is_needed_the_ui_hears_nothing_about_one() {
    // Linux, Android, the simulation, and Windows with administrator rights
    let dir = std::env::temp_dir().join(format!("wabbit-nohelper-{}", std::process::id()));
    let mon = Monitor::spawn(
        SimBackend::new(Profile::Desktop).sources(),
        dir,
        Arc::new(|| {}),
    );
    mon.settings.lock().unwrap().tcp_helper_request = Some(true);
    // the request is taken and does nothing
    wait_for(Duration::from_secs(10), || {
        mon.settings
            .lock()
            .unwrap()
            .tcp_helper_request
            .is_none()
            .then_some(())
    })
    .expect("the request stays");
    assert_eq!(status(&mon), TcpHelperStatus::NotNeeded);
}
