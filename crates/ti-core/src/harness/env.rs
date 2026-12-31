//! The environment of `ti-agent` (spec 6.11). An allowlist, never a
//! denylist: start from nothing, copy a few names from the parent, then set
//! the harness values. CI-06 checks every name set here against
//! `harness/env-names.txt`.
//!
//! There is no `OPENAI_API_KEY`: the model token goes over the bootstrap
//! pipe (patch 0011). Every Goose model name is pinned to the selected model,
//! because the model proxy refuses any other (step 4, deviation 1).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::paths::Os;
use crate::secret::SecretString;

/// Names copied from the parent on every OS. `LC_*` is every locale name.
pub const COPY_ALL: [&str; 8] = [
    "HOME", "USER", "LOGNAME", "LANG", "TMPDIR", "SHELL", "TERM", "LC_*",
];

/// Names also copied on Windows.
pub const COPY_WINDOWS: [&str; 15] = [
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
    "USERPROFILE",
    "USERNAME",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "TEMP",
    "TMP",
];

/// The closed loopback port every proxy variable of the harness points at.
pub const CLOSED_PROXY: &str = "http://127.0.0.1:1";
pub const NO_PROXY_VALUE: &str = "127.0.0.1,localhost,::1";
pub const MAC_FALLBACK_PATH: &str =
    "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";
pub const DEFAULT_CONTEXT_LIMIT: u64 = 128_000;
pub const MAX_TURNS: u32 = 200;
pub const SUBAGENT_MAX_TURNS: u32 = 50;
pub const DEFAULT_EXTENSION_TIMEOUT: u32 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Warn,
    Info,
    Debug,
}

impl LogLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            LogLevel::Warn => "warn",
            LogLevel::Info => "info",
            LogLevel::Debug => "debug",
        }
    }
}

/// What the builder needs.
pub struct EnvInput<'a> {
    pub os: Os,
    /// The parent environment.
    pub parent: Vec<(OsString, OsString)>,
    pub agent_root: PathBuf,
    pub model_port: u16,
    /// The selected model id.
    pub model: String,
    pub context_length: Option<u64>,
    pub log_level: LogLevel,
    /// Settings, Agent: the turns a subagent may take.
    pub subagent_max_turns: u32,
    /// The cached login-shell `PATH` (macOS), if the probe finished.
    pub path_probe: Option<String>,
    /// Roots of every registered project (their entries leave `PATH`).
    pub project_roots: Vec<PathBuf>,
    /// Windows: the numeric value of the inherited bootstrap handle.
    pub bootstrap_handle: Option<u64>,
    /// The model token, given only so a deliberate break can misplace it.
    /// The builder never puts it anywhere.
    pub bootstrap_token: Option<&'a SecretString>,
}

/// Builds the environment. The result is the whole environment of the
/// child: the supervisor clears the inherited one first.
pub fn build(input: &EnvInput<'_>) -> BTreeMap<String, String> {
    let windows = input.os == Os::Windows;
    let mut env = BTreeMap::new();
    let parent = |name: &str| -> Option<String> {
        input
            .parent
            .iter()
            .find(|(key, _)| {
                let key = key.to_string_lossy();
                if windows {
                    key.eq_ignore_ascii_case(name)
                } else {
                    key == name
                }
            })
            .map(|(_, value)| value.to_string_lossy().into_owned())
    };

    if ti_break!("env-pass-parent") {
        for (key, value) in &input.parent {
            env.insert(
                key.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            );
        }
    }
    let mut copy: Vec<&str> = COPY_ALL.to_vec();
    if windows {
        copy.extend(COPY_WINDOWS);
    }
    for name in copy {
        if let Some(prefix) = name.strip_suffix('*') {
            for (key, value) in &input.parent {
                let key = key.to_string_lossy();
                if key.starts_with(prefix) {
                    env.insert(key.into_owned(), value.to_string_lossy().into_owned());
                }
            }
        } else if let Some(value) = parent(name) {
            env.insert(name.to_string(), value);
        }
    }

    let agent_root = input.agent_root.to_string_lossy().into_owned();
    env.insert("GOOSE_PATH_ROOT".into(), agent_root);
    env.insert("GOOSE_PROVIDER".into(), "openai".into());
    env.insert("GOOSE_MODEL".into(), input.model.clone());
    env.insert("GOOSE_SUBAGENT_PROVIDER".into(), "openai".into());
    env.insert("GOOSE_SUBAGENT_MODEL".into(), input.model.clone());
    env.insert(
        "OPENAI_BASE_URL".into(),
        format!("http://127.0.0.1:{}/v1", input.model_port),
    );
    env.insert("GOOSE_MODE".into(), "approve".into());
    env.insert("GOOSE_DISABLE_KEYRING".into(), "1".into());
    env.insert("GOOSE_TELEMETRY_OFF".into(), "1".into());
    env.insert(
        "GOOSE_CONTEXT_LIMIT".into(),
        input
            .context_length
            .unwrap_or(DEFAULT_CONTEXT_LIMIT)
            .to_string(),
    );
    env.insert("GOOSE_MAX_TURNS".into(), MAX_TURNS.to_string());
    env.insert(
        "GOOSE_SUBAGENT_MAX_TURNS".into(),
        input.subagent_max_turns.to_string(),
    );
    env.insert(
        "GOOSE_DEFAULT_EXTENSION_TIMEOUT".into(),
        DEFAULT_EXTENSION_TIMEOUT.to_string(),
    );
    env.insert(
        "CONTEXT_FILE_NAMES".into(),
        r#"[".goosehints","AGENTS.md"]"#.into(),
    );
    if !ti_break!("env-no-osv") {
        env.insert("OSV_ENDPOINT".into(), "http://127.0.0.1:1/v1/query".into());
    }
    env.insert(
        "GOOSE_SHELL".into(),
        goose_shell(input.os, parent("SYSTEMROOT")),
    );
    for name in [
        "HTTPS_PROXY",
        "HTTP_PROXY",
        "ALL_PROXY",
        "https_proxy",
        "http_proxy",
        "all_proxy",
    ] {
        env.insert(name.to_string(), CLOSED_PROXY.into());
    }
    env.insert("NO_PROXY".into(), NO_PROXY_VALUE.into());
    env.insert("no_proxy".into(), NO_PROXY_VALUE.into());
    if windows {
        env.insert("NoDefaultCurrentDirectoryInExePath".into(), "1".into());
        if let Some(handle) = input.bootstrap_handle {
            env.insert("TI_BOOTSTRAP_HANDLE".into(), handle.to_string());
        }
    }
    env.insert("RUST_LOG".into(), input.log_level.as_str().into());
    env.insert("RUST_BACKTRACE".into(), "1".into());
    let path = match input.os {
        Os::Windows => parent("PATH").unwrap_or_default(),
        _ => input
            .path_probe
            .clone()
            .unwrap_or_else(|| MAC_FALLBACK_PATH.to_string()),
    };
    let cleaned = clean_path(&path, windows, &input.project_roots);
    env.insert(
        "PATH".into(),
        if cleaned.is_empty() && !windows {
            MAC_FALLBACK_PATH.to_string()
        } else {
            cleaned
        },
    );
    if (ti_break!("env-token-in-env") || ti_break!("it-token-in-env"))
        && let Some(token) = input.bootstrap_token
    {
        let name = ["OPENAI", "_API_KEY"].concat();
        env.insert(name, token.expose().to_string());
    }
    env
}

fn goose_shell(os: Os, system_root: Option<String>) -> String {
    match os {
        Os::Windows => {
            let root = system_root.unwrap_or_else(|| r"C:\Windows".to_string());
            format!(r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe")
        }
        _ => "/bin/bash".to_string(),
    }
}

/// Drops empty, relative, and in-project entries.
pub fn clean_path(path: &str, windows: bool, projects: &[PathBuf]) -> String {
    let separator = if windows { ';' } else { ':' };
    path.split(separator)
        .filter(|entry| !entry.is_empty())
        .filter(|entry| is_absolute(entry, windows))
        .filter(|entry| !inside_project(Path::new(entry), projects, windows))
        .collect::<Vec<_>>()
        .join(&separator.to_string())
}

fn is_absolute(entry: &str, windows: bool) -> bool {
    if windows {
        let bytes = entry.as_bytes();
        bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/')
    } else {
        entry.starts_with('/')
    }
}

fn inside_project(entry: &Path, projects: &[PathBuf], windows: bool) -> bool {
    let canonical = dunce::canonicalize(entry).unwrap_or_else(|_| entry.to_path_buf());
    let parts = |p: &Path| -> Vec<String> {
        p.components()
            .map(|c| {
                let text = c.as_os_str().to_string_lossy();
                if windows || cfg!(target_os = "macos") {
                    ti_pathguard::fold(&text)
                } else {
                    text.into_owned()
                }
            })
            .collect()
    };
    [entry.to_path_buf(), canonical].iter().any(|candidate| {
        let target = parts(candidate);
        projects.iter().any(|project| {
            let root = parts(project);
            target.len() >= root.len() && target.iter().zip(&root).all(|(a, b)| a == b)
        })
    })
}

#[cfg(test)]
#[path = "env_tests.rs"]
mod tests;
