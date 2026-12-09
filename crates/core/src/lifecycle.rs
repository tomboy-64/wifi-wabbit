//! Program lifecycle requests that outlive the UI: "restart me".
//!
//! A restart is not done where it is asked for: the UI only sets the flag and closes its
//! window, so every `Drop` (CSV sink, monitor) runs and files are closed properly. The
//! entry point then relaunches the program after the event loop has returned.

use std::sync::atomic::{AtomicBool, Ordering};

static RESTART: AtomicBool = AtomicBool::new(false);

/// Asks the entry point to start the program again once the window is closed.
pub fn request_restart() {
    RESTART.store(true, Ordering::SeqCst);
}

pub fn restart_requested() -> bool {
    RESTART.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    #[test]
    fn restart_is_a_one_way_flag() {
        // (process-global: only this test touches it)
        assert!(!super::restart_requested());
        super::request_restart();
        assert!(super::restart_requested());
    }
}
