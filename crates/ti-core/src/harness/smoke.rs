//! Smoke launch of the harness (spec 13.3): start the model proxy with no
//! upstream, launch the sidecar next to the app executable (through
//! `sandbox-exec` with the self-test on macOS), complete ACP `initialize`,
//! and stop. No API key and no upstream call.

use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::egress::AgentPid;
use crate::events::{CoreEvent, EventSink};
use crate::harness::supervisor::{self, AgentLaunch, LOG_CAP, LaunchError, RotatingLog};
use crate::model_proxy::{ModelProxy, ModelProxyOptions};
use crate::paths::{AppPaths, Os};
use crate::secret::SecretString;
use crate::transport::NoUpstream;

/// The harness fields of the smoke report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessSmoke {
    pub harness_initialized: bool,
    pub acp_protocol: Option<u32>,
    /// The self-test result on macOS, false elsewhere (no sandbox).
    pub sandboxed: Option<bool>,
    pub error: Option<String>,
}

struct Discard;

impl EventSink for Discard {
    fn emit(&self, _event: CoreEvent) {}
}

fn sidecar(dir: &Path, name: &str) -> std::path::PathBuf {
    if cfg!(windows) {
        dir.join(format!("{name}.exe"))
    } else {
        dir.join(name)
    }
}

/// Runs the smoke launch with the sidecars in `exe_dir` and app data in a
/// fresh folder under `scratch`.
pub async fn run(exe_dir: &Path, scratch: &Path) -> HarnessSmoke {
    let os = Os::current();
    let paths = AppPaths::new(scratch.join("app-data"), scratch.join("logs"));
    let failed = |error: String, sandboxed: Option<bool>| HarnessSmoke {
        harness_initialized: false,
        acp_protocol: None,
        sandboxed,
        error: Some(error),
    };
    if let Err(err) = std::fs::create_dir_all(paths.harness_cwd()) {
        return failed(err.to_string(), None);
    }
    let agent_pid = AgentPid::default();
    let proxy = match ModelProxy::start(ModelProxyOptions::new(
        Arc::new(NoUpstream),
        agent_pid.clone(),
        Arc::new(Discard),
        &SecretString::new(""),
    ))
    .await
    {
        Ok(proxy) => proxy,
        Err(err) => return failed(err.to_string(), None),
    };
    let launch = AgentLaunch::new(
        sidecar(exe_dir, "ti-agent"),
        Some(sidecar(exe_dir, "ti-mcp-files")),
        paths.clone(),
        "smoke".to_string(),
    );
    let log = Arc::new(Mutex::new(RotatingLog::new(
        paths.logs().join("ti-agent.log"),
        LOG_CAP,
    )));
    match supervisor::launch(&launch, &proxy, &agent_pid, log).await {
        Ok(running) => {
            let result = HarnessSmoke {
                harness_initialized: true,
                acp_protocol: Some(running.protocol),
                sandboxed: Some(running.sandboxed),
                error: None,
            };
            supervisor::stop(running).await;
            result
        }
        Err(err) => {
            let sandboxed = match (&err, os) {
                (LaunchError::SelfTest(_), _) => Some(false),
                (_, Os::MacOs) => None,
                _ => Some(false),
            };
            failed(err.to_string(), sandboxed)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn missing_sidecars_report_not_initialized() {
        let dir = tempfile::tempdir().unwrap();
        let result = run(&dir.path().join("no-such-dir"), dir.path()).await;
        assert!(!result.harness_initialized);
        assert_eq!(result.acp_protocol, None);
        assert!(result.error.is_some());
    }
}

#[cfg(test)]
mod real_agent {
    use super::*;

    /// The smoke runner with the real `ti-agent` (`TI_AGENT_SMOKE=<path>`).
    #[tokio::test]
    async fn smoke_runner_initializes_the_real_agent() {
        let Some(agent) = std::env::var_os("TI_AGENT_SMOKE") else {
            eprintln!("NOTE: TI_AGENT_SMOKE is not set; skipped");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::copy(agent, sidecar(&bin, "ti-agent")).unwrap();
        let probe = crate::harness::selftest::built_probe()
            .expect("ti-mcp-files is built by cargo test --workspace");
        std::fs::copy(probe, sidecar(&bin, "ti-mcp-files")).unwrap();
        let result = run(&bin, dir.path()).await;
        assert!(result.harness_initialized, "{result:?}");
        assert_eq!(result.acp_protocol, Some(1));
        if !cfg!(target_os = "macos") {
            assert_eq!(result.sandboxed, Some(false));
        }
    }
}
