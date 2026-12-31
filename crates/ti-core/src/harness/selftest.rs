//! The macOS launch self-test (spec 6.11, BE-9). Before every spawn the
//! supervisor runs `ti-mcp-files --sandbox-probe` under the same rendered
//! profile. Any failed check, a missing check, unreadable output, a missing
//! `sandbox-exec`, or a failed spawn stops the agent (fail closed).

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;

/// Every check the probe must report, in order.
pub const REQUIRED_CHECKS: [&str; 8] = [
    "outbound_tcp",
    "exec_open",
    "launch_agents_write",
    "docker_socket",
    "loopback_bind",
    "model_proxy_connect",
    "agent_config_write",
    "agent_git_write",
];

pub const PROBE_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Deserialize)]
pub struct ProbeCheck {
    pub name: String,
    pub ok: bool,
    #[serde(default)]
    pub detail: String,
}

#[derive(Debug, Deserialize)]
pub struct ProbeReport {
    pub probe: u32,
    pub checks: Vec<ProbeCheck>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SelfTestError {
    #[error("sandbox-exec is missing")]
    MissingSandboxExec,
    #[error("the probe could not start: {0}")]
    SpawnFailed(String),
    #[error("the probe gave no readable report: {0}")]
    BadOutput(String),
    #[error("{0}")]
    CheckFailed(String),
}

impl SelfTestError {
    /// The "which check" part of the UI message.
    pub fn which(&self) -> String {
        match self {
            SelfTestError::CheckFailed(name) => name.clone(),
            other => other.to_string(),
        }
    }

    /// The message the UI shows (spec 6.11).
    pub fn user_message(&self) -> String {
        format!(
            "Agent sandbox check failed: {}. The agent will not start, to keep your files and network safe. Export diagnostics from Settings, About, and send them to Texas Inference support.",
            self.which()
        )
    }
}

/// Reads the probe's output. Every required check must be present and ok.
pub fn evaluate(stdout: &[u8]) -> Result<ProbeReport, SelfTestError> {
    let line = String::from_utf8_lossy(stdout);
    let line = line
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    let report: ProbeReport =
        serde_json::from_str(line).map_err(|e| SelfTestError::BadOutput(e.to_string()))?;
    if report.probe != 1 {
        return Err(SelfTestError::BadOutput(format!(
            "probe version {}",
            report.probe
        )));
    }
    for name in REQUIRED_CHECKS {
        match report.checks.iter().find(|c| c.name == name) {
            Some(check) if check.ok => {}
            Some(check) => {
                return Err(SelfTestError::CheckFailed(format!(
                    "{name} ({})",
                    check.detail
                )));
            }
            None => return Err(SelfTestError::CheckFailed(format!("{name} (not reported)"))),
        }
    }
    Ok(report)
}

/// Runs the probe under `sandbox_exec -p <profile>` and evaluates it.
pub async fn run(
    sandbox_exec: &Path,
    profile: &str,
    probe_exe: &Path,
    home: &Path,
    agent_root: &Path,
    model_port: u16,
) -> Result<ProbeReport, SelfTestError> {
    if !sandbox_exec.is_file() {
        return Err(SelfTestError::MissingSandboxExec);
    }
    let mut command = tokio::process::Command::new(sandbox_exec);
    command
        .arg("-p")
        .arg(profile)
        .arg(probe_exe)
        .arg("--sandbox-probe")
        .arg("--home")
        .arg(home)
        .arg("--agent-root")
        .arg(agent_root)
        .arg("--model-port")
        .arg(model_port.to_string())
        .env_clear()
        .env("HOME", home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = {
        let _spawn = crate::harness::supervisor::SPAWN_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        command.spawn()
    }
    .map_err(|e| SelfTestError::SpawnFailed(e.to_string()))?;
    let output = tokio::time::timeout(PROBE_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| SelfTestError::BadOutput("the probe timed out".into()))?
        .map_err(|e| SelfTestError::SpawnFailed(e.to_string()))?;
    if !output.status.success() {
        return Err(SelfTestError::BadOutput(format!(
            "the probe exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    evaluate(&output.stdout)
}

/// The `ti-mcp-files` binary next to the test executable's target folder.
#[cfg(test)]
pub fn built_probe() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.parent()?;
    let name = if cfg!(windows) {
        "ti-mcp-files.exe"
    } else {
        "ti-mcp-files"
    };
    let path = dir.join(name);
    path.is_file().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(skip: Option<&str>, fail: Option<&str>) -> String {
        let checks: Vec<String> = REQUIRED_CHECKS
            .iter()
            .filter(|name| Some(**name) != skip)
            .map(|name| {
                format!(
                    r#"{{"name":"{name}","ok":{},"detail":"d"}}"#,
                    Some(*name) != fail
                )
            })
            .collect();
        format!(r#"{{"probe":1,"checks":[{}]}}"#, checks.join(","))
    }

    #[test]
    fn every_failing_check_is_named() {
        assert!(evaluate(report(None, None).as_bytes()).is_ok());
        for name in REQUIRED_CHECKS {
            let err = evaluate(report(None, Some(name)).as_bytes()).unwrap_err();
            assert!(err.which().starts_with(name), "{err:?}");
            assert!(
                err.user_message()
                    .starts_with(&format!("Agent sandbox check failed: {name}"))
            );
            let err = evaluate(report(Some(name), None).as_bytes()).unwrap_err();
            assert!(err.which().contains("not reported"));
        }
        assert!(matches!(
            evaluate(b"garbage"),
            Err(SelfTestError::BadOutput(_))
        ));
        assert!(matches!(evaluate(b""), Err(SelfTestError::BadOutput(_))));
        assert!(matches!(
            evaluate(br#"{"probe":2,"checks":[]}"#),
            Err(SelfTestError::BadOutput(_))
        ));
    }

    #[tokio::test]
    async fn missing_sandbox_exec_and_failed_spawn_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let err = run(
            &dir.path().join("no-sandbox-exec"),
            "(version 1)",
            Path::new("/x"),
            dir.path(),
            dir.path(),
            1,
        )
        .await
        .unwrap_err();
        assert_eq!(err, SelfTestError::MissingSandboxExec);
        assert!(err.user_message().contains("The agent will not start"));
        // A sandbox-exec that is not executable.
        let fake = dir.path().join("sandbox-exec");
        std::fs::write(&fake, "not a program").unwrap();
        let err = run(
            &fake,
            "(version 1)",
            Path::new("/x"),
            dir.path(),
            dir.path(),
            1,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(
                err,
                SelfTestError::SpawnFailed(_) | SelfTestError::BadOutput(_)
            ),
            "{err:?}"
        );
    }

    /// The real probe without a sandbox fails closed (the LaunchAgents write
    /// succeeds). Runs when `cargo test --workspace` has built the probe.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[tokio::test]
    async fn real_probe_without_a_sandbox_fails_closed() {
        let Some(probe) = built_probe() else {
            eprintln!("NOTE: ti-mcp-files is not built; run cargo test --workspace");
            return;
        };
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        // A pass-through stand-in for sandbox-exec: drops `-p <profile>`.
        let fake = dir.path().join("sandbox-exec");
        std::fs::write(&fake, "#!/bin/sh\nshift 2\nexec \"$@\"\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let err = run(&fake, "(version 1)", &probe, dir.path(), dir.path(), port)
            .await
            .unwrap_err();
        assert!(matches!(err, SelfTestError::CheckFailed(_)), "{err:?}");
    }

    /// macOS: the real profile and the real probe pass, and a profile
    /// without the exec deny fails on `exec_open`.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn real_sandbox_self_test_passes_and_fails_closed() {
        use crate::harness::sandbox::{ProfilePaths, SANDBOX_EXEC, render};
        let probe = built_probe().expect("ti-mcp-files is built by cargo test --workspace");
        let dir = tempfile::tempdir().unwrap();
        let home = dunce::canonicalize(dir.path()).unwrap().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let paths = ProfilePaths {
            home: home.clone(),
            app_data: home.join("app"),
            agent_root: home.join("app/agent"),
            logs: home.join("logs"),
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let profile = render(&paths);
        let report = run(
            Path::new(SANDBOX_EXEC),
            &profile,
            &probe,
            &home,
            &home.join("app/agent"),
            port,
        )
        .await;
        assert!(report.is_ok(), "{report:?}");
        let weak: String = profile
            .lines()
            .filter(|l| !l.starts_with("(deny process-exec"))
            .collect::<Vec<_>>()
            .join("\n");
        let err = run(
            Path::new(SANDBOX_EXEC),
            &weak,
            &probe,
            &home,
            &home.join("app/agent"),
            port,
        )
        .await
        .unwrap_err();
        assert!(err.which().starts_with("exec_open"), "{err:?}");
    }
}
