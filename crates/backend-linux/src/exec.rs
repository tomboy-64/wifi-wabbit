//! Runs a helper program (`nmcli`, `gsettings`, `dhcpcd`) with a timeout and
//! returns its stdout. Used only for *reading* settings, never for changing them.
//!
//! Stdout is drained in a thread while we wait, so output larger than the pipe
//! buffer cannot make the child block (and then look like a timeout).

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

/// Everything a finished program left behind (for callers that need the exit code or stderr).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    /// `None` = killed by a signal.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

fn drain<R: Read + Send + 'static>(r: Option<R>) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut r) = r {
            let _ = r.read_to_string(&mut s);
        }
        s
    })
}

/// Like [`run`], but a non-zero exit status is a result, not an error: returns exit code
/// and stderr as well. `LC_ALL=C`.
pub fn run_full(program: &str, args: &[&str], timeout: Duration) -> Result<Output, ExecError> {
    let mut child = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => ExecError::NotInstalled,
            _ => ExecError::Failed(e.to_string()),
        })?;
    // Both pipes are drained while we wait, so large output cannot block the child.
    let out_reader = drain(child.stdout.take());
    let err_reader = drain(child.stderr.take());
    let t0 = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if t0.elapsed() < timeout => thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                // Do not join the readers: a grandchild of the program (e.g. `sh -c "sleep …"`)
                // may still hold the pipes; the threads end by themselves when it exits.
                return Err(ExecError::Timeout);
            }
            Err(e) => return Err(ExecError::Failed(e.to_string())),
        }
    };
    Ok(Output {
        code: status.code(),
        stdout: out_reader.join().unwrap_or_default(),
        stderr: err_reader.join().unwrap_or_default(),
    })
}

/// stdout of a program that exited successfully; otherwise why not.
/// `LC_ALL=C` keeps the output format independent of the user's language.
pub fn run(program: &str, args: &[&str], timeout: Duration) -> Result<String, ExecError> {
    let o = run_full(program, args, timeout)?;
    if o.success() {
        Ok(o.stdout)
    } else {
        Err(ExecError::Failed(format!(
            "exit status {}",
            o.code.map_or("?".to_string(), |c| c.to_string())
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
    fn run_full_returns_code_and_stderr_instead_of_failing() {
        let o = run_full(
            "sh",
            &["-c", "echo out; echo problem >&2; exit 126"],
            DEFAULT_TIMEOUT,
        )
        .unwrap();
        assert_eq!(
            (o.code, o.stdout.trim(), o.stderr.trim()),
            (Some(126), "out", "problem")
        );
        assert!(!o.success());
        assert!(
            run_full("sh", &["-c", "exit 0"], DEFAULT_TIMEOUT)
                .unwrap()
                .success()
        );
        assert_eq!(
            run_full("definitely-not-a-program-xyz", &[], DEFAULT_TIMEOUT),
            Err(ExecError::NotInstalled)
        );
        // a signal has no exit code
        assert_eq!(
            run_full("sh", &["-c", "kill -9 $$"], DEFAULT_TIMEOUT)
                .unwrap()
                .code,
            None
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
    fn timeout_kills_the_child() {
        let t0 = Instant::now();
        assert_eq!(
            run("sleep", &["5"], Duration::from_millis(150)),
            Err(ExecError::Timeout)
        );
        assert!(t0.elapsed() < Duration::from_secs(3));
    }
}
