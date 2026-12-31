//! Smoke mode state and timer (spec section 13.3).
//!
//! `--smoke` makes the app write a `SmokeReport` to the file named by
//! `TI_SMOKE_OUT` once the UI calls `smoke_ready`, then exit 0. If the UI never
//! calls it, a 90 second timer exits 1 without writing anything. The harness
//! starts at launch (sidecars next to the executable), and its result fills
//! `harness_initialized`, `acp_protocol`, and `sandboxed`.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

/// Command line flag that turns on smoke mode.
pub const SMOKE_FLAG: &str = "--smoke";
/// Environment variable naming the report file.
pub const SMOKE_OUT_ENV: &str = "TI_SMOKE_OUT";
/// How long smoke mode waits for the UI before it exits 1.
pub const SMOKE_TIMEOUT: Duration = Duration::from_secs(90);
/// Script the core injects into the webview only in smoke mode.
pub const SMOKE_INIT_SCRIPT: &str = "window.__TI_SMOKE__ = true;";

/// Smoke state managed by Tauri. `out` is `None` outside smoke mode.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SmokeState {
    pub out: Option<PathBuf>,
}

impl SmokeState {
    pub fn enabled(&self) -> bool {
        self.out.is_some()
    }
}

/// Why smoke mode could not start.
#[derive(Debug, PartialEq, Eq)]
pub enum SmokeError {
    MissingOut,
}

impl std::fmt::Display for SmokeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SmokeError::MissingOut => {
                write!(f, "--smoke needs {SMOKE_OUT_ENV} set to the report path")
            }
        }
    }
}

/// Builds the smoke state from the process arguments (program name first) and
/// the value of `TI_SMOKE_OUT`.
pub fn from_args<I>(args: I, out_env: Option<OsString>) -> Result<SmokeState, SmokeError>
where
    I: IntoIterator<Item = OsString>,
{
    let smoke = args.into_iter().skip(1).any(|arg| arg == SMOKE_FLAG);
    if !smoke {
        return Ok(SmokeState::default());
    }
    match out_env {
        Some(path) if !path.is_empty() => Ok(SmokeState {
            out: Some(PathBuf::from(path)),
        }),
        _ => Err(SmokeError::MissingOut),
    }
}

/// What the app does after `smoke_ready`.
#[derive(Debug, PartialEq, Eq)]
pub enum ReadyOutcome {
    /// Not in smoke mode: nothing happens.
    Ignore,
    /// Report written (0) or failed to write (1): exit with this code.
    Exit(i32),
}

/// Handles `smoke_ready`: writes the report with the harness result (spec
/// 13.3) and says how to exit. `harness` is `None` only when the harness
/// launch did not finish; its fields are then `null`.
pub fn on_ready(
    state: &SmokeState,
    regions: Vec<String>,
    harness: Option<ti_core::harness::smoke::HarnessSmoke>,
) -> ReadyOutcome {
    let Some(out) = &state.out else {
        return ReadyOutcome::Ignore;
    };
    let mut report = ti_core::smoke::SmokeReport::phase1(regions);
    if let Some(harness) = harness {
        if let Some(error) = &harness.error {
            eprintln!("smoke: harness: {error}");
        }
        report.harness_initialized = Some(harness.harness_initialized);
        report.acp_protocol = harness.acp_protocol;
        report.sandboxed = harness.sandboxed;
    }
    match ti_core::smoke::write_report(out, &report) {
        Ok(()) => ReadyOutcome::Exit(0),
        Err(err) => {
            eprintln!("smoke: cannot write {}: {err}", out.display());
            ReadyOutcome::Exit(1)
        }
    }
}

/// Starts the smoke timer. `on_expire` runs once after `timeout` unless the
/// process has already exited.
pub fn arm_timeout<F>(timeout: Duration, on_expire: F) -> std::thread::JoinHandle<()>
where
    F: FnOnce() + Send + 'static,
{
    std::thread::Builder::new()
        .name("smoke-timeout".into())
        .spawn(move || {
            std::thread::sleep(timeout);
            on_expire();
        })
        .expect("spawn smoke timer thread")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn no_flag_means_smoke_off() {
        let state = from_args(args(&["texas-inference"]), Some("x".into())).unwrap();
        assert!(!state.enabled());
    }

    #[test]
    fn flag_with_out_turns_smoke_on() {
        let state = from_args(
            args(&["texas-inference", "--smoke"]),
            Some("/r.json".into()),
        );
        assert_eq!(state.unwrap().out, Some(PathBuf::from("/r.json")));
    }

    #[test]
    fn flag_as_program_name_is_ignored() {
        let state = from_args(args(&["--smoke"]), None).unwrap();
        assert!(!state.enabled());
    }

    #[test]
    fn flag_without_out_is_an_error() {
        assert_eq!(
            from_args(args(&["texas-inference", "--smoke"]), None),
            Err(SmokeError::MissingOut)
        );
        assert_eq!(
            from_args(args(&["texas-inference", "--smoke"]), Some("".into())),
            Err(SmokeError::MissingOut)
        );
    }

    #[test]
    fn ready_outside_smoke_mode_is_a_no_op() {
        assert_eq!(
            on_ready(&SmokeState::default(), vec!["chat".into()], None),
            ReadyOutcome::Ignore
        );
    }

    #[test]
    fn ready_in_smoke_mode_writes_report_and_exits_zero() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("smoke.json");
        let state = SmokeState {
            out: Some(out.clone()),
        };
        let regions = vec!["sidebar".into(), "chat".into(), "rightPanel".into()];
        assert_eq!(
            on_ready(&state, regions.clone(), None),
            ReadyOutcome::Exit(0)
        );
        let json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(out).unwrap()).unwrap();
        assert_eq!(json["ui_rendered"], true);
        assert_eq!(json["regions"], serde_json::json!(regions));
        assert!(json["harness_initialized"].is_null());
        assert!(json["acp_protocol"].is_null());
        assert!(json["sandboxed"].is_null());
    }

    #[test]
    fn ready_exits_one_when_report_cannot_be_written() {
        let dir = tempfile::tempdir().unwrap();
        let state = SmokeState {
            out: Some(dir.path().join("missing").join("smoke.json")),
        };
        assert_eq!(on_ready(&state, vec![], None), ReadyOutcome::Exit(1));
    }

    #[test]
    fn harness_result_fills_the_report() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("smoke.json");
        let state = SmokeState {
            out: Some(out.clone()),
        };
        let harness = ti_core::harness::smoke::HarnessSmoke {
            harness_initialized: true,
            acp_protocol: Some(1),
            sandboxed: Some(true),
            error: None,
        };
        let regions = vec!["sidebar".into(), "chat".into(), "rightPanel".into()];
        assert_eq!(
            on_ready(&state, regions, Some(harness)),
            ReadyOutcome::Exit(0)
        );
        let json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(out).unwrap()).unwrap();
        assert_eq!(json["harness_initialized"], true);
        assert_eq!(json["acp_protocol"], 1);
        assert_eq!(json["sandboxed"], true);
    }

    #[test]
    fn timeout_fires_after_delay() {
        let (tx, rx) = std::sync::mpsc::channel();
        let start = std::time::Instant::now();
        arm_timeout(Duration::from_millis(50), move || tx.send(()).unwrap());
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(start.elapsed() >= Duration::from_millis(50));
    }

    #[test]
    fn production_timeout_is_ninety_seconds() {
        assert_eq!(SMOKE_TIMEOUT, Duration::from_secs(90));
    }
}

/// The harness smoke result, filled by a task started at launch.
#[derive(Clone, Default)]
pub struct HarnessSmokeState {
    pub result: std::sync::Arc<std::sync::Mutex<Option<ti_core::harness::smoke::HarnessSmoke>>>,
    pub done: std::sync::Arc<tokio::sync::Notify>,
}

impl HarnessSmokeState {
    /// The result, waiting up to `limit` for the launch to finish.
    pub async fn wait(&self, limit: Duration) -> Option<ti_core::harness::smoke::HarnessSmoke> {
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            let notified = self.done.notified();
            if let Some(result) = self.result.lock().ok().and_then(|r| r.clone()) {
                return Some(result);
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return None;
            }
        }
    }
}
