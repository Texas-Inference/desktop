//! App data, logs, and agent root locations (spec 6.1).

use std::path::{Path, PathBuf};

/// Bundle identifier, also the folder name under the OS app data folders.
pub const APP_ID: &str = "ai.texasinference.desktop";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    app_data: PathBuf,
    logs: PathBuf,
}

/// The OS family whose layout to use. Linux is a CI test platform only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    MacOs,
    Windows,
    Linux,
}

impl Os {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Os::MacOs
        } else if cfg!(windows) {
            Os::Windows
        } else {
            Os::Linux
        }
    }
}

impl AppPaths {
    /// Explicit folders, for tests and `ti-testhost`.
    pub fn new(app_data: impl Into<PathBuf>, logs: impl Into<PathBuf>) -> Self {
        Self {
            app_data: app_data.into(),
            logs: logs.into(),
        }
    }

    /// The spec 6.1 layout, read from the given environment lookup
    /// (`HOME` on macOS and Linux, `APPDATA` and `LOCALAPPDATA` on Windows).
    pub fn for_os(os: Os, env: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let path = |name: &str| env(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        match os {
            Os::MacOs => {
                let home = path("HOME")?;
                Some(Self::new(
                    home.join("Library/Application Support").join(APP_ID),
                    home.join("Library/Logs").join(APP_ID),
                ))
            }
            Os::Windows => Some(Self::new(
                path("APPDATA")?.join(APP_ID),
                path("LOCALAPPDATA")?.join(APP_ID).join("logs"),
            )),
            Os::Linux => {
                let home = path("HOME");
                let data = path("XDG_DATA_HOME")
                    .or_else(|| home.clone().map(|h| h.join(".local/share")))?;
                let state =
                    path("XDG_STATE_HOME").or_else(|| home.map(|h| h.join(".local/state")))?;
                Some(Self::new(
                    data.join(APP_ID),
                    state.join(APP_ID).join("logs"),
                ))
            }
        }
    }

    /// The layout for the running OS from the process environment.
    pub fn platform_default() -> Option<Self> {
        Self::for_os(Os::current(), |name| std::env::var(name).ok())
    }

    pub fn app_data(&self) -> &Path {
        &self.app_data
    }
    pub fn logs(&self) -> &Path {
        &self.logs
    }
    /// `GOOSE_PATH_ROOT`.
    pub fn agent_root(&self) -> PathBuf {
        self.app_data.join("agent")
    }
    /// The harness working folder, empty and owned by the core.
    pub fn harness_cwd(&self) -> PathBuf {
        self.agent_root().join("cwd")
    }
    pub fn bundled_skills(&self) -> PathBuf {
        self.agent_root().join("config").join("skills")
    }
    pub fn settings(&self) -> PathBuf {
        self.app_data.join("settings.json")
    }
    pub fn device(&self) -> PathBuf {
        self.app_data.join("device.json")
    }
    pub fn projects(&self) -> PathBuf {
        self.app_data.join("projects.json")
    }
    pub fn sessions(&self, project_id: &str) -> PathBuf {
        self.app_data
            .join("sessions")
            .join(format!("{project_id}.json"))
    }
    pub fn consent(&self, project_id: &str) -> PathBuf {
        self.app_data
            .join("consent")
            .join(format!("{project_id}.json"))
    }
    pub fn mcp(&self, project_id: &str) -> PathBuf {
        self.app_data.join("mcp").join(format!("{project_id}.json"))
    }
    /// Always-allowed egress hosts per project.
    pub fn egress_grants(&self) -> PathBuf {
        self.app_data.join("egress.json")
    }
    /// Candidate loop rules, prompt tweaks, and chain templates under 7-day probation.
    pub fn probation(&self) -> PathBuf {
        self.app_data.join("probation.json")
    }
    /// Persisted QuotaGovernor state (RFC-1 L1).
    pub fn quota_state(&self) -> PathBuf {
        self.app_data.join("quota-state.json")
    }
    /// Host, port, source, decision, and bytes per connection, never content.
    pub fn egress_log(&self) -> PathBuf {
        self.app_data.join("egress-log.jsonl")
    }
    /// The high-water version of every HMAC-protected file, itself under
    /// the HMAC, so a rolled-back file is refused (`store::integrity`).
    pub fn integrity_versions(&self) -> PathBuf {
        self.app_data.join("integrity.json")
    }
    pub fn unsaved(&self, project_id: &str, chat_id: &str) -> PathBuf {
        self.app_data
            .join("unsaved")
            .join(project_id)
            .join(format!("{chat_id}.jsonl"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn macos_layout() {
        let paths = AppPaths::for_os(Os::MacOs, env(&[("HOME", "/Users/t")])).unwrap();
        let data = PathBuf::from("/Users/t/Library/Application Support/ai.texasinference.desktop");
        assert_eq!(paths.app_data(), data);
        assert_eq!(
            paths.logs(),
            PathBuf::from("/Users/t/Library/Logs/ai.texasinference.desktop")
        );
        assert_eq!(paths.agent_root(), data.join("agent"));
        assert_eq!(paths.harness_cwd(), data.join("agent").join("cwd"));
        assert_eq!(paths.bundled_skills(), data.join("agent/config/skills"));
        assert_eq!(paths.egress_log(), data.join("egress-log.jsonl"));
        assert_eq!(paths.egress_grants(), data.join("egress.json"));
        assert_eq!(paths.consent("p1"), data.join("consent").join("p1.json"));
        assert_eq!(paths.unsaved("p1", "c1"), data.join("unsaved/p1/c1.jsonl"));
    }

    #[test]
    fn windows_layout() {
        let paths = AppPaths::for_os(
            Os::Windows,
            env(&[
                ("APPDATA", r"C:\Users\t\AppData\Roaming"),
                ("LOCALAPPDATA", r"C:\Users\t\AppData\Local"),
            ]),
        )
        .unwrap();
        assert_eq!(
            paths.app_data(),
            PathBuf::from(r"C:\Users\t\AppData\Roaming").join(APP_ID)
        );
        assert_eq!(
            paths.logs(),
            PathBuf::from(r"C:\Users\t\AppData\Local")
                .join(APP_ID)
                .join("logs")
        );
    }

    #[test]
    fn missing_environment_gives_none() {
        assert!(AppPaths::for_os(Os::MacOs, env(&[])).is_none());
        assert!(AppPaths::for_os(Os::Windows, env(&[("APPDATA", "x")])).is_none());
        assert!(AppPaths::for_os(Os::MacOs, env(&[("HOME", "")])).is_none());
    }
}
