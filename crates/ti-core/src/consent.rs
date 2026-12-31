//! Consent (spec 6.9): the lattice, the prompt options per kind, chat grants
//! in memory, and saved grants in HMAC files under `app_data`.
//!
//! Deny beats Ask beats Allow. A grant can only settle an Ask, never a Deny.
//! Once and chat grants live in memory and die on restart. An exact-command
//! grant applies only while the chat's write counter is unchanged. Saved
//! grants (user MCP tool, egress host) are keyed by the project registry id
//! and stored in `app_data`, never in the project folder. No "always" exists
//! for shell commands, Sensitive writes, or outside writes.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::events::{ApprovalKind, ApprovalOption, ApprovalOptionKind};
use crate::paths::AppPaths;
use crate::store::integrity::Integrity;

/// A policy or consent decision. The order is the lattice: the larger wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Decision {
    Allow,
    Ask,
    Deny,
}

impl Decision {
    /// The stricter of two decisions.
    pub fn and(self, other: Decision) -> Decision {
        self.max(other)
    }
}

/// What an Ask is about, with the exact path, command, or tool a grant can
/// cover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    SensitiveWrite { path: PathBuf },
    OutsideWrite { path: PathBuf },
    Shell { command: String },
    OutsideRead { path: PathBuf },
    McpTool { server: String, tool: String },
    Other,
}

impl Subject {
    pub fn kind(&self) -> ApprovalKind {
        match self {
            Subject::SensitiveWrite { .. } => ApprovalKind::SensitiveWrite,
            Subject::OutsideWrite { .. } => ApprovalKind::OutsideWrite,
            Subject::Shell { .. } => ApprovalKind::Shell,
            Subject::OutsideRead { .. } => ApprovalKind::OutsideRead,
            Subject::McpTool { .. } => ApprovalKind::McpTool,
            Subject::Other => ApprovalKind::Other,
        }
    }
}

/// Integrity kinds (bound into each file's MAC).
pub const CONSENT_KIND: &str = "consent";
pub const EGRESS_KIND: &str = "egress";

pub const OPTION_ALLOW_ONCE: &str = "allow_once";
pub const OPTION_ALLOW_CHAT: &str = "allow_chat";
pub const OPTION_ALLOW_ALWAYS: &str = "allow_always";
pub const OPTION_DENY: &str = "deny";

fn option(id: &str, label: &str, kind: ApprovalOptionKind) -> ApprovalOption {
    ApprovalOption {
        id: id.to_string(),
        label: label.to_string(),
        kind,
    }
}

/// The options of a prompt kind (spec 6.9 table).
pub fn options(kind: ApprovalKind) -> Vec<ApprovalOption> {
    let once = option(
        OPTION_ALLOW_ONCE,
        "Allow once",
        ApprovalOptionKind::AllowOnce,
    );
    let deny = option(OPTION_DENY, "Deny", ApprovalOptionKind::Deny);
    let chat = |label: &str| option(OPTION_ALLOW_CHAT, label, ApprovalOptionKind::AllowChat);
    match kind {
        ApprovalKind::SensitiveWrite | ApprovalKind::Other => vec![once, deny],
        ApprovalKind::OutsideWrite => vec![once, chat("Allow this path for this chat"), deny],
        ApprovalKind::Shell => {
            let mut list = vec![once, chat("Allow this exact command for this chat")];
            if ti_break!("consent-always-shell") {
                list.push(option(
                    OPTION_ALLOW_ALWAYS,
                    "Always allow this command",
                    ApprovalOptionKind::AllowAlways,
                ));
            }
            list.push(deny);
            list
        }
        ApprovalKind::OutsideRead => vec![once, chat("Allow this folder for this chat"), deny],
        ApprovalKind::McpTool => vec![
            once,
            chat("Allow for this chat"),
            option(
                OPTION_ALLOW_ALWAYS,
                "Always allow this tool in this project",
                ApprovalOptionKind::AllowAlways,
            ),
            deny,
        ],
    }
}

/// The options of one prompt. "Allow this folder for this chat" names the
/// exact folder it grants, and is not offered for the home folder, a volume
/// root, or a folder that holds the home folder.
pub fn options_for(subject: &Subject) -> Vec<ApprovalOption> {
    let mut list = options(subject.kind());
    if let Subject::OutsideRead { path } = subject {
        let folder = read_folder(path);
        if folder_too_broad(&folder, home_folder().as_deref()) {
            list.retain(|o| o.kind != ApprovalOptionKind::AllowChat);
        } else if let Some(chat) = list
            .iter_mut()
            .find(|o| o.kind == ApprovalOptionKind::AllowChat)
        {
            chat.label = format!("Allow this folder for this chat: {}", folder.display());
        }
    }
    list
}

fn home_folder() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

/// The home folder itself, a volume root, or any folder holding the home
/// folder.
pub fn folder_too_broad(folder: &Path, home: Option<&Path>) -> bool {
    if ti_break!("consent-broad-folder") {
        return false;
    }
    if folder.parent().is_none() || folder.as_os_str().is_empty() {
        return true;
    }
    home.is_some_and(|home| {
        let home = dunce::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
        home.starts_with(folder) || dunce::canonicalize(folder).is_ok_and(|f| home.starts_with(f))
    })
}

/// The user's answer to an approval card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    AllowOnce,
    AllowChat,
    AllowAlways,
    Deny,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConsentError {
    #[error("this prompt has no such option")]
    OptionNotOffered,
    #[error("saved grant could not be written: {0}")]
    Save(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum ChatGrant {
    Path(PathBuf),
    Folder(PathBuf),
    Command { text: String, writes: u64 },
    McpTool { server: String, tool: String },
}

#[derive(Default, Serialize, Deserialize)]
struct ChatState {
    project_id: String,
    grants: Vec<ChatGrant>,
    writes: u64,
}

/// Saved grants of one project, `consent/<project-id>.json`.
#[derive(Default, Serialize, Deserialize)]
struct SavedFile {
    /// `<server>__<tool>` names.
    mcp_tools: BTreeSet<String>,
    /// Only written by the `consent-persist-chat` break.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    chats: BTreeMap<String, ChatStateFile>,
}

#[derive(Default, Serialize, Deserialize)]
struct ChatStateFile {
    grants: Vec<ChatGrant>,
}

/// The consent store of one app run.
pub struct Consent {
    paths: AppPaths,
    integrity: Integrity,
    chats: Mutex<HashMap<String, ChatState>>,
    saved: Mutex<HashMap<String, SavedFile>>,
}

impl Consent {
    pub fn new(paths: AppPaths, integrity: Integrity) -> Self {
        Self {
            paths,
            integrity,
            chats: Mutex::new(HashMap::new()),
            saved: Mutex::new(HashMap::new()),
        }
    }

    fn chats(&self) -> std::sync::MutexGuard<'_, HashMap<String, ChatState>> {
        self.chats.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn with_saved<R>(&self, project_id: &str, f: impl FnOnce(&mut SavedFile) -> R) -> R {
        let mut saved = self.saved.lock().unwrap_or_else(|p| p.into_inner());
        let entry = saved.entry(project_id.to_string()).or_insert_with(|| {
            self.integrity
                .load(&self.paths.consent(project_id), CONSENT_KIND, project_id)
                .unwrap_or_default()
        });
        f(entry)
    }

    fn save(&self, project_id: &str) -> Result<(), ConsentError> {
        let saved = self.saved.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(file) = saved.get(project_id) {
            self.integrity
                .save(
                    &self.paths.consent(project_id),
                    CONSENT_KIND,
                    project_id,
                    file,
                )
                .map_err(|e| ConsentError::Save(e.to_string()))?;
        }
        Ok(())
    }

    /// Applies grants to a policy decision. Only an Ask can be settled, and
    /// only to Allow.
    pub fn settle(
        &self,
        policy: Decision,
        project_id: &str,
        chat_id: &str,
        subject: &Subject,
    ) -> Decision {
        if policy != Decision::Ask {
            return policy;
        }
        if self.is_granted(project_id, chat_id, subject) {
            Decision::Allow
        } else {
            Decision::Ask
        }
    }

    fn is_granted(&self, project_id: &str, chat_id: &str, subject: &Subject) -> bool {
        if let Subject::McpTool { server, tool } = subject {
            let name = format!("{server}__{tool}");
            if self.with_saved(project_id, |file| file.mcp_tools.contains(&name)) {
                return true;
            }
        }
        if ti_break!("consent-persist-chat") {
            self.load_persisted_chat(project_id, chat_id);
        }
        let chats = self.chats();
        let Some(state) = chats.get(chat_id).filter(|s| s.project_id == project_id) else {
            return false;
        };
        state.grants.iter().any(|grant| match (grant, subject) {
            (ChatGrant::Path(granted), Subject::OutsideWrite { path }) => granted == path,
            (ChatGrant::Folder(folder), Subject::OutsideRead { path }) => {
                path.components().count() >= folder.components().count()
                    && path
                        .components()
                        .zip(folder.components())
                        .all(|(a, b)| a == b)
            }
            (ChatGrant::Command { text, writes }, Subject::Shell { command }) => {
                text == command
                    && (*writes == state.writes
                        || ti_break!("consent-never-void")
                        || ti_break!("it-command-grant-never-void"))
            }
            (ChatGrant::McpTool { server, tool }, Subject::McpTool { server: s, tool: t }) => {
                server == s && tool == t
            }
            _ => false,
        })
    }

    /// Saved MCP tool grants of a project, for policy.
    ///
    /// Unannotated saved MCP tools default to write-capable (`covers_writes: true`)
    /// so pathless invocations still prompt via `policy.rs` (`pathless_write`).
    /// Callers of `Consent::settle` must honor `PolicyDecision::settleable`.
    pub fn mcp_grants(&self, project_id: &str) -> BTreeMap<String, crate::policy::McpGrant> {
        self.with_saved(project_id, |file| {
            file.mcp_tools
                .iter()
                .map(|name| {
                    (
                        name.clone(),
                        crate::policy::McpGrant {
                            covers_writes: !ti_break!("consent-mcp-grant-no-write"),
                        },
                    )
                })
                .collect()
        })
    }

    /// Records the user's answer. Allow once and Deny store nothing.
    pub fn record(
        &self,
        project_id: &str,
        chat_id: &str,
        subject: &Subject,
        answer: Answer,
    ) -> Result<(), ConsentError> {
        let offered = options_for(subject);
        let wanted = match answer {
            Answer::AllowOnce => ApprovalOptionKind::AllowOnce,
            Answer::AllowChat => ApprovalOptionKind::AllowChat,
            Answer::AllowAlways => ApprovalOptionKind::AllowAlways,
            Answer::Deny => ApprovalOptionKind::Deny,
        };
        if !offered.iter().any(|o| o.kind == wanted) {
            return Err(ConsentError::OptionNotOffered);
        }
        match answer {
            Answer::AllowOnce | Answer::Deny => Ok(()),
            Answer::AllowChat => {
                let mut chats = self.chats();
                let state = chats
                    .entry(chat_id.to_string())
                    .or_insert_with(|| ChatState {
                        project_id: project_id.to_string(),
                        ..ChatState::default()
                    });
                let grant = match subject {
                    Subject::OutsideWrite { path } => ChatGrant::Path(path.clone()),
                    Subject::OutsideRead { path } => ChatGrant::Folder(read_folder(path)),
                    Subject::Shell { command } => ChatGrant::Command {
                        text: command.clone(),
                        writes: state.writes,
                    },
                    Subject::McpTool { server, tool } => ChatGrant::McpTool {
                        server: server.clone(),
                        tool: tool.clone(),
                    },
                    Subject::SensitiveWrite { .. } | Subject::Other => {
                        return Err(ConsentError::OptionNotOffered);
                    }
                };
                state.grants.push(grant);
                drop(chats);
                if ti_break!("consent-persist-chat") {
                    self.persist_chat(project_id, chat_id)?;
                }
                Ok(())
            }
            Answer::AllowAlways => match subject {
                Subject::McpTool { server, tool } => {
                    self.with_saved(project_id, |file| {
                        file.mcp_tools.insert(format!("{server}__{tool}"));
                    });
                    self.save(project_id)
                }
                _ => Err(ConsentError::OptionNotOffered),
            },
        }
    }

    /// The agent wrote a file in this chat (write tool, `make_dir`, an MCP
    /// tool, or a shell change the watcher attributes to the chat). Every
    /// exact-command grant made before is void from now on.
    pub fn note_write(&self, chat_id: &str) {
        crate::shellcheck::invalidate_git_hazard_cache();
        if let Some(state) = self.chats().get_mut(chat_id) {
            state.writes = state.writes.wrapping_add(1);
        }
    }

    /// An approved shell command ran in this chat, voiding all other
    /// exact-command grants. When `keep_command` is `Some(cmd)` (an
    /// `AllowChat`-settled repeat run), only a grant for `cmd` that was still
    /// valid before this bump (`*writes == prev`) is refreshed to the new
    /// write counter so previously voided grants can never be resurrected.
    pub fn note_write_from_shell(&self, chat_id: &str, keep_command: Option<&str>) {
        crate::shellcheck::invalidate_git_hazard_cache();
        if let Some(state) = self.chats().get_mut(chat_id) {
            let prev = state.writes;
            state.writes = prev.wrapping_add(1);
            if let Some(cmd) = keep_command {
                for grant in &mut state.grants {
                    if let ChatGrant::Command { text, writes } = grant
                        && text == cmd
                        && *writes == prev
                    {
                        *writes = state.writes;
                    }
                }
            }
        }
    }

    /// Any file change in the project while one of its agents runs voids
    /// every exact-command grant in that project (audit M5).
    pub fn note_write_project(&self, project_id: &str) {
        crate::shellcheck::invalidate_git_hazard_cache();
        for state in self.chats().values_mut() {
            if state.project_id == project_id {
                state.writes = state.writes.wrapping_add(1);
            }
        }
    }

    /// Registers a chat with its project (so a write is counted even before
    /// the first grant).
    pub fn open_chat(&self, project_id: &str, chat_id: &str) {
        self.chats()
            .entry(chat_id.to_string())
            .or_insert_with(|| ChatState {
                project_id: project_id.to_string(),
                ..ChatState::default()
            });
    }

    /// Drops a chat's grants (chat deleted).
    pub fn close_chat(&self, chat_id: &str) {
        self.chats().remove(chat_id);
    }

    fn persist_chat(&self, project_id: &str, chat_id: &str) -> Result<(), ConsentError> {
        let grants = self
            .chats()
            .get(chat_id)
            .map(|s| s.grants.clone())
            .unwrap_or_default();
        self.with_saved(project_id, |file| {
            file.chats
                .insert(chat_id.to_string(), ChatStateFile { grants });
        });
        self.save(project_id)
    }

    fn load_persisted_chat(&self, project_id: &str, chat_id: &str) {
        let grants = self.with_saved(project_id, |file| {
            file.chats.get(chat_id).map(|c| c.grants.clone())
        });
        if let Some(grants) = grants {
            let mut chats = self.chats();
            let state = chats
                .entry(chat_id.to_string())
                .or_insert_with(|| ChatState {
                    project_id: project_id.to_string(),
                    ..ChatState::default()
                });
            if state.grants.is_empty() {
                state.grants = grants;
            }
        }
    }
}

/// "Allow this folder for this chat": the folder itself, or the parent of a
/// file.
pub fn read_folder(path: &Path) -> PathBuf {
    if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| path.to_path_buf())
    }
}

/// Egress always grants in `app_data/egress.json` with an HMAC (spec 6.1,
/// 6.9). Implements step 4's `GrantStore`.
pub struct EgressGrantFile {
    path: PathBuf,
    integrity: Integrity,
}

impl EgressGrantFile {
    pub fn new(paths: &AppPaths, integrity: Integrity) -> Arc<Self> {
        Arc::new(Self {
            path: paths.egress_grants(),
            integrity,
        })
    }
}

impl crate::egress::GrantStore for EgressGrantFile {
    fn load(&self) -> HashMap<String, BTreeSet<String>> {
        self.integrity
            .load(&self.path, EGRESS_KIND, "app")
            .unwrap_or_default()
    }

    fn save(&self, grants: &HashMap<String, BTreeSet<String>>) {
        if let Err(err) = self.integrity.save(&self.path, EGRESS_KIND, "app", grants) {
            tracing::warn!(error = %err, "egress grants could not be saved");
        }
    }
}

#[cfg(test)]
mod tests;
