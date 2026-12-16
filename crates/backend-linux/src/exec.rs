//! Runs a helper program (`nmcli`, `gsettings`, `dhcpcd`) with a timeout and
//! returns its stdout. Used for *reading* settings, never for changing them; the one other use
//! is the "Scan now!" button (`scan::rescan_with_nmcli`).
//!
//! Stdout is drained in a thread while we wait, so output larger than the pipe
//! buffer cannot make the child block (and then look like a timeout). It is taken as bytes and
//! converted with replacement characters: a value that is not valid UTF-8 (a name from the
//! network) costs that character, not the whole output.

use std::io::Read;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Why no output is available – the text goes into the UI tooltips.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExecError {
    NotInstalled,
    Failed(String),
    Timeout,
}

impl std::fmt::Display for ExecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExecError::NotInstalled => write!(f, "not installed"),
            ExecError::Failed(s) => write!(f, "{s}"),
            ExecError::Timeout => write!(f, "timed out"),
        }
    }
}

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);

fn drain<R: Read + Send + 'static>(r: Option<R>) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut r) = r {
            let _ = r.read_to_end(&mut bytes); // what was read before an error still counts
        }
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// stdout of a program that exited successfully; otherwise why not.
/// `LC_ALL=C` keeps the output format independent of the user's language.
pub fn run(program: &str, args: &[&str], timeout: Duration) -> Result<String, ExecError> {
    let mut child = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => ExecError::NotInstalled,
            _ => ExecError::Failed(e.to_string()),
        })?;
    let out_reader = drain(child.stdout.take());
    let t0 = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if t0.elapsed() < timeout => thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                // Do not join the reader: a grandchild of the program (e.g. `sh -c "sleep …"`)
                // may still hold the pipe; the thread ends by itself when it exits.
                return Err(ExecError::Timeout);
            }
            Err(e) => return Err(ExecError::Failed(e.to_string())),
        }
    };
    if status.success() {
        Ok(out_reader.join().unwrap_or_default())
    } else {
        Err(ExecError::Failed(format!(
            "exit status {}",
            status.code().map_or("?".to_string(), |c| c.to_string())
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_output_and_exit_status() {
        assert_eq!(
            run("sh", &["-c", "echo hi"], DEFAULT_TIMEOUT)
                .unwrap()
                .trim(),
            "hi"
        );
        assert_eq!(
            run("sh", &["-c", "exit 3"], DEFAULT_TIMEOUT),
            Err(ExecError::Failed("exit status 3".into()))
        );
        assert_eq!(
            run("definitely-not-a-program-xyz", &[], DEFAULT_TIMEOUT),
            Err(ExecError::NotInstalled)
        );
    }

    #[test]
    fn large_output_does_not_deadlock() {
        // 1 MiB > pipe buffer: would hang forever if stdout were only read after exit
        let out = run(
            "sh",
            &["-c", "head -c 1048576 /dev/zero | tr '\\0' 'x'"],
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(out.len(), 1_048_576);
    }

    #[test]
    fn output_that_is_not_utf8_keeps_everything_else() {
        // 0xFF is no UTF-8 at all; before, the whole output became an empty string
        let out = run("sh", &["-c", "printf 'ok\\377more'"], DEFAULT_TIMEOUT).unwrap();
        assert_eq!(out, "ok\u{FFFD}more");
        // a truncated multi-byte sequence at the very end
        let out = run("sh", &["-c", "printf 'x\\303'"], DEFAULT_TIMEOUT).unwrap();
        assert_eq!(out, "x\u{FFFD}");
    }

    #[test]
    fn timeout_kills_the_child() {
        let t0 = Instant::now();
        assert_eq!(
            run("sleep", &["5"], Duration::from_millis(150)),
            Err(ExecError::Timeout)
        );
        assert!(t0.elapsed() < Duration::from_secs(3));
    }
}
