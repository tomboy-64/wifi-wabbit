//! One-time setup that makes passive DNS timing possible: give the program's own file
//! `cap_net_raw+ep` (via `pkexec setcap`, i.e. one system authentication dialog), then
//! restart it. See [`crate::caps`] for why the capability is dropped again right after the
//! socket was opened.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use wifi_wabbit_core::models::SetupOffer;

use crate::caps;
use crate::exec::{self, ExecError};

/// Time the person gets to type the password.
pub const AUTH_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Clone, Debug, PartialEq)]
pub struct Tools {
    pub pkexec: PathBuf,
    pub setcap: PathBuf,
}

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Absolute path of `name`, searched in `dirs` in order.
pub fn find_in(dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    dirs.iter().map(|d| d.join(name)).find(|p| is_executable(p))
}

/// `PATH` plus the sbin directories (`setcap` lives in `/usr/sbin`, often missing from a user's PATH).
fn search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    dirs.extend(["/usr/sbin", "/sbin", "/usr/bin", "/bin"].map(PathBuf::from));
    dirs
}

/// `pkexec` and `setcap`, or what is missing (with the package that provides it).
pub fn find_tools_in(dirs: &[PathBuf]) -> Result<Tools, String> {
    let pkexec = find_in(dirs, "pkexec").ok_or("pkexec not found (package polkit)")?;
    let setcap =
        find_in(dirs, "setcap").ok_or("setcap not found (package libcap / libcap2-bin)")?;
    Ok(Tools { pkexec, setcap })
}

pub fn find_tools() -> Result<Tools, String> {
    find_tools_in(&search_dirs())
}

/// Explains a failed `pkexec` run.
pub fn explain_failure(code: Option<i32>, stderr: &str) -> String {
    let detail = stderr.trim();
    let with = |msg: &str| {
        if detail.is_empty() {
            msg.to_string()
        } else {
            format!("{msg} ({detail})")
        }
    };
    match code {
        Some(126) => {
            "The authentication dialog was dismissed, or this user is not allowed to do it.".into()
        }
        Some(127) => {
            with("Authentication was not possible – is a polkit agent running in this session?")
        }
        Some(c) => with(&format!("setcap failed (exit status {c})")),
        None => with("setcap was terminated by a signal"),
    }
}

/// Runs `pkexec setcap cap_net_raw+ep <exe>` and checks the result on the file.
/// `verify` reads back whether the file now carries the capability.
pub fn apply(
    tools: &Tools,
    exe: &Path,
    verify: impl Fn(&Path) -> io::Result<bool>,
    timeout: Duration,
) -> Result<String, String> {
    let (pkexec, setcap, exe_s) = (
        tools
            .pkexec
            .to_str()
            .ok_or("pkexec path is not valid UTF-8")?,
        tools
            .setcap
            .to_str()
            .ok_or("setcap path is not valid UTF-8")?,
        exe.to_str()
            .ok_or("the program's path is not valid UTF-8")?,
    );
    match exec::run_full(pkexec, &[setcap, "cap_net_raw+ep", exe_s], timeout) {
        Ok(o) if o.success() => {}
        Ok(o) => return Err(explain_failure(o.code, &o.stderr)),
        Err(ExecError::Timeout) => {
            return Err(format!(
                "Timed out after {} s waiting for the authentication.",
                timeout.as_secs()
            ));
        }
        Err(e) => return Err(format!("pkexec could not be run: {e}")),
    }
    match verify(exe) {
        Ok(true) => Ok(format!(
            "cap_net_raw is now set on {exe_s}. Restart the program to use it."
        )),
        Ok(false) => Err(format!(
            "setcap reported success, but {exe_s} carries no capability afterwards \
             (file system without extended attribute support?)"
        )),
        Err(e) => Err(format!(
            "setcap ran, but the result could not be checked: {e}"
        )),
    }
}

/// What the UI should offer, and an addition to the explanation.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Assessment {
    pub offer: Option<SetupOffer>,
    pub note: Option<String>,
}

/// Decides from the facts. `file_cap`: does the executable carry the capability; `file_changed`:
/// when its attributes last changed; `started`: when this program started.
pub fn assess(
    exe: &Path,
    file_cap: io::Result<bool>,
    file_changed: Option<SystemTime>,
    started: SystemTime,
    tools: &Result<Tools, String>,
) -> Assessment {
    let exe_s = exe.display();
    if matches!(file_cap, Ok(true)) {
        return if file_changed.is_some_and(|t| t >= started) {
            // Granted while we were running: a restart picks it up.
            Assessment {
                offer: Some(SetupOffer::Restart {
                    label: "Restart to enable DNS measurement".into(),
                    detail: format!(
                        "{exe_s} now carries cap_net_raw, but this running program started before that. Restart it to use it."
                    ),
                }),
                note: None,
            }
        } else {
            // Already there when we started, and still not effective: a restart would not change anything.
            Assessment {
                offer: None,
                note: Some(format!(
                    "{exe_s} already carries cap_net_raw, but this program did not receive it. \
                     Usual causes: the file system is mounted nosuid, or the program is started through a launcher or sandbox that drops capabilities."
                )),
            }
        };
    }
    match tools {
        Ok(_) => Assessment {
            offer: Some(SetupOffer::Apply {
                label: "Enable DNS measurement".into(),
                detail: format!(
                    "Asks for your password (system authentication), then runs: setcap cap_net_raw+ep {exe_s}, and restarts the program. \
                     The program uses the capability only to open the listening socket at start and drops it right after. \
                     The capability is lost whenever the file is replaced (e.g. by a rebuild)."
                ),
            }),
            note: None,
        },
        Err(why) => Assessment {
            offer: None,
            note: Some(format!("The button is not available: {why}.")),
        },
    }
}

/// [`assess`] for this program, from the real system.
pub fn assess_here(started: SystemTime) -> Assessment {
    use std::os::unix::fs::MetadataExt;
    let Ok(exe) = std::env::current_exe() else {
        return Assessment::default();
    };
    let changed = exe.metadata().ok().map(|m| {
        SystemTime::UNIX_EPOCH
            + Duration::new(
                m.ctime().max(0) as u64,
                m.ctime_nsec().clamp(0, 999_999_999) as u32,
            )
    });
    assess(
        &exe,
        caps::file_has_net_raw(&exe),
        changed,
        started,
        &find_tools(),
    )
}

/// The whole setup for this program (blocks until the authentication is done).
pub fn run_here() -> Result<String, String> {
    let exe =
        std::env::current_exe().map_err(|e| format!("cannot find the program's own file: {e}"))?;
    let tools = find_tools()?;
    apply(&tools, &exe, caps::file_has_net_raw, AUTH_TIMEOUT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wabbit-setup-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[test]
    fn tools_are_found_in_order_and_missing_ones_are_named() {
        let (a, b) = (tmp("a"), tmp("b"));
        script(&b, "pkexec", "exit 0");
        let dirs = [a.clone(), b.clone()];
        assert_eq!(find_in(&dirs, "pkexec"), Some(b.join("pkexec")));
        assert_eq!(find_in(&dirs, "setcap"), None);
        let e = find_tools_in(&dirs).unwrap_err();
        assert!(e.contains("setcap") && e.contains("libcap"), "{e}");
        script(&a, "setcap", "exit 0");
        let t = find_tools_in(&dirs).unwrap();
        assert_eq!((t.pkexec, t.setcap), (b.join("pkexec"), a.join("setcap")));
        // a directory or a non-executable file is not a tool
        std::fs::create_dir(a.join("pkexec")).unwrap();
        std::fs::write(a.join("x"), "").unwrap();
        assert_eq!(find_in(&[a], "x"), None);
    }

    #[test]
    fn pkexec_failures_are_explained() {
        assert!(explain_failure(Some(126), "").contains("dismissed"));
        let m = explain_failure(Some(127), "Error getting authority: no agent\n");
        assert!(m.contains("polkit agent") && m.contains("no agent"), "{m}");
        assert!(
            explain_failure(
                Some(1),
                "Failed to set capabilities on file 'x': Operation not supported"
            )
            .contains("exit status 1")
        );
        assert!(explain_failure(None, "").contains("signal"));
    }

    /// pkexec stand-in: runs its arguments as the command, like the real one after authentication.
    fn fake_tools(dir: &Path, pkexec_body: &str, setcap_body: &str) -> Tools {
        Tools {
            pkexec: script(dir, "pkexec", pkexec_body),
            setcap: script(dir, "setcap", setcap_body),
        }
    }

    #[test]
    fn apply_passes_the_right_command_and_verifies_the_result() {
        let d = tmp("ok");
        let log = d.join("args");
        let t = fake_tools(
            &d,
            r#"exec "$@""#,
            &format!(r#"echo "$@" > {}"#, log.display()),
        );
        let exe = d.join("wifi-wabbit");
        let msg = apply(&t, &exe, |_| Ok(true), Duration::from_secs(10)).unwrap();
        assert!(
            msg.contains("cap_net_raw is now set") && msg.contains("Restart"),
            "{msg}"
        );
        // exactly: setcap cap_net_raw+ep <exe> – nothing broader, no shell involved
        assert_eq!(
            std::fs::read_to_string(&log).unwrap().trim(),
            format!("cap_net_raw+ep {}", exe.display())
        );
    }

    #[test]
    fn apply_reports_dismissed_dialog_failed_setcap_and_unverified_result() {
        let d = tmp("fail");
        let exe = d.join("wifi-wabbit");
        let t = fake_tools(&d, "exit 126", "exit 0");
        assert!(
            apply(&t, &exe, |_| Ok(true), Duration::from_secs(10))
                .unwrap_err()
                .contains("dismissed")
        );
        let t = fake_tools(&d, r#"exec "$@""#, "echo 'not supported' >&2; exit 1");
        let e = apply(&t, &exe, |_| Ok(true), Duration::from_secs(10)).unwrap_err();
        assert!(
            e.contains("exit status 1") && e.contains("not supported"),
            "{e}"
        );
        // success without effect (e.g. file system without xattrs) must not be reported as success
        let t = fake_tools(&d, r#"exec "$@""#, "exit 0");
        let e = apply(&t, &exe, |_| Ok(false), Duration::from_secs(10)).unwrap_err();
        assert!(e.contains("carries no capability"), "{e}");
        let e = apply(
            &t,
            &exe,
            |_| Err(io::Error::other("boom")),
            Duration::from_secs(10),
        )
        .unwrap_err();
        assert!(
            e.contains("could not be checked") && e.contains("boom"),
            "{e}"
        );
    }

    #[test]
    fn apply_gives_up_when_nobody_answers_the_dialog() {
        let d = tmp("timeout");
        let t = fake_tools(&d, "sleep 5", "exit 0");
        let t0 = std::time::Instant::now();
        let e = apply(&t, &d.join("x"), |_| Ok(true), Duration::from_millis(200)).unwrap_err();
        assert!(e.contains("Timed out"), "{e}");
        assert!(t0.elapsed() < Duration::from_secs(3));
    }

    /// The real `setcap` (if present and permitted here) must produce what our parser reads back.
    #[test]
    fn real_setcap_output_is_recognised_by_the_parser() {
        let Some(real) = find_in(&search_dirs(), "setcap") else {
            return eprintln!("setcap not installed, skipped");
        };
        let d = tmp("real");
        let exe = d.join("wifi-wabbit");
        std::fs::write(&exe, b"#!/bin/sh\n").unwrap();
        assert!(!caps::file_has_net_raw(&exe).unwrap());
        // pkexec stand-in (a real one would ask for a password), real setcap
        let t = Tools {
            pkexec: script(&d, "pkexec", r#"exec "$@""#),
            setcap: real,
        };
        match apply(&t, &exe, caps::file_has_net_raw, Duration::from_secs(20)) {
            Ok(msg) => assert!(msg.contains("cap_net_raw is now set"), "{msg}"),
            Err(e) if e.contains("exit status") => {
                return eprintln!("real setcap not permitted here, skipped: {e}");
            }
            Err(e) => panic!("{e}"),
        }
        assert!(caps::file_has_net_raw(&exe).unwrap());
        // …and replacing the file's content removes the capability again (the "lost on rebuild" claim)
        std::fs::write(&exe, b"#!/bin/sh\n# rebuilt\n").unwrap();
        assert!(
            !caps::file_has_net_raw(&exe).unwrap(),
            "writing to the file must clear the capability"
        );
    }

    // ── what is offered ──

    fn tools_ok() -> Result<Tools, String> {
        Ok(Tools {
            pkexec: "/usr/bin/pkexec".into(),
            setcap: "/usr/sbin/setcap".into(),
        })
    }
    const EXE: &str = "/home/mb/wifi-wabbit";

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn offers_the_button_when_the_file_has_no_capability() {
        let a = assess(
            Path::new(EXE),
            Ok(false),
            Some(at(100)),
            at(500),
            &tools_ok(),
        );
        match a.offer {
            Some(SetupOffer::Apply { label, detail }) => {
                assert_eq!(label, "Enable DNS measurement");
                assert!(
                    detail.contains("setcap cap_net_raw+ep /home/mb/wifi-wabbit")
                        && detail.contains("rebuild"),
                    "{detail}"
                );
            }
            o => panic!("{o:?}"),
        }
        // an unreadable attribute (e.g. unsupported file system) counts as "not set": the button may still try
        assert!(matches!(
            assess(
                Path::new(EXE),
                Err(io::Error::other("x")),
                None,
                at(500),
                &tools_ok()
            )
            .offer,
            Some(SetupOffer::Apply { .. })
        ));
    }

    #[test]
    fn without_pkexec_or_setcap_the_reason_is_given_instead_of_a_dead_button() {
        let a = assess(
            Path::new(EXE),
            Ok(false),
            None,
            at(500),
            &Err("pkexec not found (package polkit)".into()),
        );
        assert_eq!(a.offer, None);
        assert!(a.note.unwrap().contains("pkexec not found"));
    }

    #[test]
    fn capability_granted_while_running_asks_for_a_restart() {
        let a = assess(
            Path::new(EXE),
            Ok(true),
            Some(at(900)),
            at(500),
            &tools_ok(),
        );
        assert!(matches!(a.offer, Some(SetupOffer::Restart { .. })), "{a:?}");
    }

    #[test]
    fn capability_that_was_there_at_start_but_is_not_effective_is_not_a_restart_loop() {
        // File changed *before* we started, yet we lack the capability: restarting cannot help.
        let a = assess(
            Path::new(EXE),
            Ok(true),
            Some(at(100)),
            at(500),
            &tools_ok(),
        );
        assert_eq!(a.offer, None);
        let n = a.note.unwrap();
        assert!(
            n.contains("already carries cap_net_raw") && n.contains("nosuid"),
            "{n}"
        );
    }
}
