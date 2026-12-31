//! The integration test harness (spec 12.2): temp folders, the real `Core`
//! with the real `ti-agent` (`TI_AGENT_BIN=<path>`), the mock upstream, and
//! a scripted UI that answers approvals and egress prompts.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ti_core::app::{Core, CoreOptions};
use ti_core::events::{Approval, ApprovalOptionKind, ChannelSink, CoreEvent, StopReason};
use ti_core::keychain::{Account, KeychainError, SecretStore};
use ti_core::paths::{AppPaths, Os};
use ti_core::secret::SecretString;
use ti_core::transport::pooled::PooledPlainKeyTransport;

use crate::mock_upstream::{MockUpstream, Script};

/// The gate: the path of a built `ti-agent`, or `None` to skip.
pub fn agent_bin() -> Option<PathBuf> {
    let path = std::env::var_os("TI_AGENT_BIN").map(PathBuf::from)?;
    assert!(
        path.is_file(),
        "TI_AGENT_BIN={} is not a file",
        path.display()
    );
    Some(path)
}

/// `ti-mcp-files`: `TI_MCP_FILES_BIN`, else the build next to the test
/// executable (`cargo build -p ti-mcp-files` or `cargo test --workspace`).
pub fn mcp_files_bin() -> PathBuf {
    if let Some(path) = std::env::var_os("TI_MCP_FILES_BIN") {
        return PathBuf::from(path);
    }
    let exe = std::env::current_exe().unwrap();
    let dir = exe.parent().and_then(Path::parent).unwrap();
    let path = dir.join(if cfg!(windows) {
        "ti-mcp-files.exe"
    } else {
        "ti-mcp-files"
    });
    assert!(
        path.is_file(),
        "{} is missing: run `cargo build -p ti-mcp-files` first",
        path.display()
    );
    path
}

/// Skips the calling test when `TI_AGENT_BIN` is not set.
#[macro_export]
macro_rules! gate {
    () => {
        match $crate::it::agent_bin() {
            Some(bin) => bin,
            None => {
                eprintln!("NOTE: TI_AGENT_BIN is not set; skipped");
                return;
            }
        }
    };
}

/// An in-memory keychain for tests.
#[derive(Default)]
pub struct MemoryKeychain(Mutex<HashMap<String, String>>);

impl SecretStore for MemoryKeychain {
    fn get(&self, account: &Account) -> Result<SecretString, KeychainError> {
        let name = account.name()?;
        self.0
            .lock()
            .unwrap()
            .get(&name)
            .map(|v| SecretString::new(v.clone()))
            .ok_or(KeychainError::NotFound)
    }
    fn set(&self, account: &Account, value: &SecretString) -> Result<(), KeychainError> {
        self.0
            .lock()
            .unwrap()
            .insert(account.name()?, value.expose().to_string());
        Ok(())
    }
    fn delete(&self, account: &Account) -> Result<(), KeychainError> {
        self.0.lock().unwrap().remove(&account.name()?);
        Ok(())
    }
}

/// What the scripted UI answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Allow,
    AllowChat,
    Deny,
    /// Never answer (the card stays open).
    Ignore,
}

pub type ApprovalRule = Arc<dyn Fn(&Approval) -> Answer + Send + Sync>;

/// Everything one test needs.
pub struct Env {
    pub dir: tempfile::TempDir,
    pub base: PathBuf,
    pub home: PathBuf,
    pub paths: AppPaths,
    pub core: Core,
    pub mock: MockUpstream,
    pub keychain: Arc<MemoryKeychain>,
    pub api_key: String,
    events: Arc<Mutex<Vec<CoreEvent>>>,
    rule: Arc<Mutex<ApprovalRule>>,
    egress_rule: Arc<Mutex<String>>,
    pub agent: PathBuf,
}

#[derive(Default)]
pub struct EnvOptions {
    pub watchdog_silence: Option<Duration>,
    pub watch_projects: bool,
    /// Reuse the folders of an earlier `Env` (a restart).
    pub reuse: Option<(tempfile::TempDir, Arc<MemoryKeychain>)>,
    /// Extra entries on the agent's `PATH` (first).
    pub path_prefix: Vec<PathBuf>,
}

fn base_env(home: &Path, tmp: &Path, path_prefix: &[PathBuf]) -> Vec<(OsString, OsString)> {
    let mut path: Vec<String> = path_prefix
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    path.push("/usr/local/bin:/usr/bin:/bin".into());
    vec![
        ("HOME".into(), home.as_os_str().to_owned()),
        ("USER".into(), "tester".into()),
        ("LOGNAME".into(), "tester".into()),
        ("LANG".into(), "C.UTF-8".into()),
        ("SHELL".into(), "/bin/sh".into()),
        ("TMPDIR".into(), tmp.as_os_str().to_owned()),
        ("PATH".into(), path.join(":").into()),
    ]
}

impl Env {
    pub async fn start(agent: PathBuf, script: Script) -> Self {
        Self::start_with(agent, script, EnvOptions::default()).await
    }

    pub async fn start_with(agent: PathBuf, script: Script, options: EnvOptions) -> Self {
        let (dir, keychain) = match options.reuse {
            Some(reused) => reused,
            None => (
                tempfile::tempdir().unwrap(),
                Arc::new(MemoryKeychain::default()),
            ),
        };
        let base = dunce::canonicalize(dir.path()).unwrap();
        let home = base.join("home");
        let tmp = base.join("tmp");
        std::fs::create_dir_all(home.join("Documents")).unwrap();
        std::fs::create_dir_all(&tmp).unwrap();
        let paths = AppPaths::new(base.join("app-data"), base.join("logs"));
        let api_key = match keychain.get(&Account::ApiKey) {
            Ok(key) => key.expose().to_string(),
            Err(_) => {
                let key = format!("sk-ti-test-{}", ti_core::ulid::new().to_lowercase());
                keychain
                    .set(&Account::ApiKey, &SecretString::new(key.clone()))
                    .unwrap();
                key
            }
        };
        let mock = MockUpstream::start(script).await.unwrap();
        let transport = PooledPlainKeyTransport::with_test_upstream(
            &SecretString::new(api_key.clone()),
            &mock.base_url(),
        )
        .unwrap();
        let mcp_files = mcp_files_bin();
        let mut opts = CoreOptions::new(paths.clone(), agent.clone(), keychain.clone());
        opts.home = home.clone();
        opts.mcp_files_exe = mcp_files;
        opts.transport = Some(Arc::new(transport));
        opts.model = Some(crate::mock_upstream::MODEL.into());
        opts.parent_env = base_env(&home, &tmp, &options.path_prefix);
        opts.watchdog_silence = options.watchdog_silence;
        opts.watch_projects = options.watch_projects;
        // The macOS IT run uses the real sandbox and its launch self-test.
        opts.sandbox = cfg!(target_os = "macos") && std::env::var_os("TI_IT_NO_SANDBOX").is_none();
        opts.os = Os::current();
        let (sink, mut rx) = ChannelSink::new();
        let core = Core::start(opts, Arc::new(sink)).await.unwrap();
        let events: Arc<Mutex<Vec<CoreEvent>>> = Arc::default();
        let rule: Arc<Mutex<ApprovalRule>> = Arc::new(Mutex::new(Arc::new(|_| Answer::Allow)));
        let egress_rule = Arc::new(Mutex::new("deny".to_string()));
        {
            let events = events.clone();
            let rule = rule.clone();
            let egress_rule = egress_rule.clone();
            let core = core.clone();
            tokio::spawn(async move {
                while let Some(event) = rx.recv().await {
                    match &event {
                        CoreEvent::ApprovalRequested { approval, .. }
                            if !approval.options.is_empty() =>
                        {
                            let answer = (rule.lock().unwrap().clone())(approval);
                            let kind = match answer {
                                Answer::Allow => Some(ApprovalOptionKind::AllowOnce),
                                Answer::AllowChat => Some(ApprovalOptionKind::AllowChat),
                                Answer::Deny => Some(ApprovalOptionKind::Deny),
                                Answer::Ignore => None,
                            };
                            if let Some(kind) = kind
                                && let Some(option) =
                                    approval.options.iter().find(|o| o.kind == kind)
                            {
                                core.answer_approval(&approval.id, &option.id);
                            }
                        }
                        CoreEvent::EgressRequest { request_id, .. } => {
                            let answer = egress_rule.lock().unwrap().clone();
                            if answer != "ignore" {
                                let _ = core.answer_egress(request_id, &answer);
                            }
                        }
                        _ => {}
                    }
                    events.lock().unwrap().push(event);
                }
            });
        }
        Self {
            dir,
            base,
            home,
            paths,
            core,
            mock,
            keychain,
            api_key,
            events,
            rule,
            egress_rule,
            agent,
        }
    }

    /// Restarts the core over the same folders and keychain.
    pub async fn restart(self, script: Script) -> Self {
        let Env {
            dir,
            keychain,
            core,
            agent,
            ..
        } = self;
        core.quit();
        tokio::time::sleep(Duration::from_millis(500)).await;
        Self::start_with(
            agent,
            script,
            EnvOptions {
                reuse: Some((dir, keychain)),
                ..EnvOptions::default()
            },
        )
        .await
    }

    pub fn set_rule(&self, rule: impl Fn(&Approval) -> Answer + Send + Sync + 'static) {
        *self.rule.lock().unwrap() = Arc::new(rule);
    }

    pub fn set_egress_answer(&self, answer: &str) {
        *self.egress_rule.lock().unwrap() = answer.to_string();
    }

    pub fn events(&self) -> Vec<CoreEvent> {
        self.events.lock().unwrap().clone()
    }

    /// Copies a fixture folder into `home/Documents/<name>` and opens it.
    pub fn project_from(&self, fixture: Option<&str>, name: &str) -> (String, PathBuf) {
        let target = self.home.join("Documents").join(name);
        std::fs::create_dir_all(&target).unwrap();
        if let Some(fixture) = fixture {
            copy_dir(&fixture_dir(fixture), &target);
        }
        let meta = self.core.open_project(&target).unwrap();
        (meta.id, PathBuf::from(meta.root))
    }

    /// Waits for the first event at or after `from` that `pick` accepts.
    pub async fn wait_for<T>(
        &self,
        from: usize,
        timeout: Duration,
        mut pick: impl FnMut(&CoreEvent) -> Option<T>,
    ) -> Option<T> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            {
                let events = self.events.lock().unwrap();
                for event in events.iter().skip(from) {
                    if let Some(found) = pick(event) {
                        return Some(found);
                    }
                }
            }
            if tokio::time::Instant::now() > deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    pub fn mark(&self) -> usize {
        self.events.lock().unwrap().len()
    }

    /// Sends a prompt and waits for the turn to end.
    pub async fn turn(&self, chat_id: &str, text: &str) -> StopReason {
        let from = self.mark();
        self.core.send_prompt(chat_id, text, None).await.unwrap();
        self.wait_turn(chat_id, from, Duration::from_secs(90)).await
    }

    pub async fn wait_turn(&self, chat_id: &str, from: usize, timeout: Duration) -> StopReason {
        let chat = chat_id.to_string();
        self.wait_for(from, timeout, |e| match e {
            CoreEvent::TurnEnded {
                chat_id,
                stop_reason,
            } if *chat_id == chat => Some(*stop_reason),
            _ => None,
        })
        .await
        .unwrap_or_else(|| {
            panic!(
                "the turn of {chat} did not end; events: {:#?}",
                self.events().iter().rev().take(15).collect::<Vec<_>>()
            )
        })
    }

    /// Approvals the user was asked (cards with options).
    pub fn asked(&self) -> Vec<Approval> {
        self.events()
            .into_iter()
            .filter_map(|e| match e {
                CoreEvent::ApprovalRequested { approval, .. } if !approval.options.is_empty() => {
                    Some(approval)
                }
                _ => None,
            })
            .collect()
    }

    /// Every approval and how it was settled: (approval, decision, by, autoMode).
    pub fn settled(
        &self,
    ) -> Vec<(
        Approval,
        ti_core::events::Decision,
        ti_core::events::DecidedBy,
        Option<bool>,
    )> {
        let events = self.events();
        let mut out = Vec::new();
        for event in &events {
            if let CoreEvent::ApprovalResolved {
                approval_id,
                decision,
                by,
                auto_mode,
                ..
            } = event
                && let Some(approval) = events.iter().find_map(|e| match e {
                    CoreEvent::ApprovalRequested { approval, .. }
                        if &approval.id == approval_id =>
                    {
                        Some(approval.clone())
                    }
                    _ => None,
                })
            {
                out.push((approval, *decision, *by, *auto_mode));
            }
        }
        out
    }

    pub fn tool_calls(&self) -> Vec<ti_core::events::ToolCall> {
        self.events()
            .into_iter()
            .filter_map(|e| match e {
                CoreEvent::ToolCall { call, .. } => Some(call),
                _ => None,
            })
            .collect()
    }

    /// The result text of a tool call.
    pub fn result_of(&self, tool_call_id: &str) -> Option<(ti_core::events::ToolStatus, String)> {
        self.events().into_iter().find_map(|e| match e {
            CoreEvent::ToolUpdate {
                tool_call_id: id,
                status,
                result: Some(result),
                ..
            } if id == tool_call_id => Some((status, result.text)),
            _ => None,
        })
    }

    pub fn errors(&self) -> Vec<(String, String)> {
        self.events()
            .into_iter()
            .filter_map(|e| match e {
                CoreEvent::Error { code, message, .. } => Some((code, message)),
                _ => None,
            })
            .collect()
    }
}

/// `tests/fixtures/<name>`.
pub fn fixture_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

/// Copies a folder (symlinks are recreated as symlinks).
pub fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        let kind = entry.file_type().unwrap();
        if kind.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(std::fs::read_link(entry.path()).unwrap(), &target).unwrap();
        } else if kind.is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// Every file under `dir` whose bytes contain `needle`.
pub fn files_containing(dir: &Path, needle: &[u8]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            out.extend(files_containing(&path, needle));
        } else if kind.is_file()
            && let Ok(bytes) = std::fs::read(&path)
            && bytes.windows(needle.len()).any(|w| w == needle)
        {
            out.push(path);
        }
    }
    out
}

/// Every file under `dir` whose name contains `part`.
pub fn files_named(dir: &Path, part: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            out.extend(files_named(&path, part));
        } else if entry.file_name().to_string_lossy().contains(part) {
            out.push(path);
        }
    }
    out
}
