//! Permission broker (spec 6.8, 6.9, 6.11): `request_permission` goes to
//! policy, then consent, then the UI when the decision is Ask. Goose only
//! ever gets `allow_once` or `reject_once` (or `cancelled`), and an Allow
//! carries `_meta.ti`: `writeTargets` for `write` and `edit`, and
//! `shellProfile` (plus the per-command `egressProxy` for an approved
//! command) for `shell`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};
use ti_pathguard::ProjectRoot;
use tokio::sync::oneshot;

use crate::consent::{self, Answer, Consent, Decision, Subject};
use crate::egress::{CredentialScope, EgressCredentials};
use crate::events::{
    Approval, ApprovalKind, ApprovalPreview, CoreEvent, DecidedBy, Decision as UiDecision,
    EventSink, Risk, ToolCategory,
};
use crate::harness::acp_client::answer;
use crate::policy::{self, PermissionInput, PolicyContext, PolicyDecision, ShellProfile};
use crate::shellcheck::ShellOs;

/// The chat a Goose session belongs to.
#[derive(Debug, Clone)]
pub struct ChatContext {
    pub chat_id: String,
    pub project_id: String,
    pub root: ProjectRoot,
    /// Enabled user MCP servers of the project.
    pub user_servers: Vec<String>,
    /// The chat's auto mode switch (spec 6.8.1).
    pub auto_mode: bool,
    /// An escalation of the chat waits for the user (audit m3).
    pub escalation_pending: bool,
    /// Strict read-only Adversarial Auditor session (RFC-1 L3).
    /// Evaluated in `Broker::decide` BEFORE `policy::auto::settle` and
    /// `consent.settle`.
    pub read_only_auditor: bool,
}

/// Strict `(tool_name, extension_name)` allowlist for `read_only_auditor`
/// sessions (RFC-1 L3). `shell` is additionally gated on
/// `shellcheck::Verdict::ReadOnly`.
pub const AUDITOR_READ_ONLY_TOOL_PAIRS: &[(&str, &str)] = &[
    ("ti-files__read_file", "ti-files"),
    ("ti-files__list_files", "ti-files"),
    ("ti-files__search_files", "ti-files"),
    ("tree", "developer"),
    ("read_image", "developer"),
    ("shell", "developer"),
    ("analyze", "analyze"),
    ("analyze", "developer"),
];

/// Runs before the core answers an allowed `write` or `edit`: the store
/// takes its snapshots here (spec 9.2).
pub trait WriteHook: Send + Sync {
    fn before_write(&self, chat: &ChatContext, tool_call_id: &str, targets: &[PathBuf]);
}

/// Maps a root Goose session to its chat (step 6 backs it with the store).
pub trait ChatDirectory: Send + Sync {
    fn chat_for_session(&self, session_id: &str) -> Option<ChatContext>;
    /// Canonical roots of every registered project.
    fn project_roots(&self) -> Vec<PathBuf>;
}

/// The user's answer to an approval card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiAnswer {
    Option(String),
    Cancelled,
}

/// Pending approvals waiting for the UI.
pub struct UiApprovals {
    events: Arc<dyn EventSink>,
    pending: Mutex<HashMap<String, (String, oneshot::Sender<UiAnswer>)>>,
}

impl UiApprovals {
    pub fn new(events: Arc<dyn EventSink>) -> Arc<Self> {
        Arc::new(Self {
            events,
            pending: Mutex::new(HashMap::new()),
        })
    }

    fn lock(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<String, (String, oneshot::Sender<UiAnswer>)>> {
        self.pending.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Emits `approval_requested` and returns the answer channel. Several
    /// may be pending at once; the UI queues them per chat.
    pub fn ask(&self, chat_id: &str, approval: Approval) -> oneshot::Receiver<UiAnswer> {
        let (tx, rx) = oneshot::channel();
        self.lock()
            .insert(approval.id.clone(), (chat_id.to_string(), tx));
        self.events.emit(CoreEvent::ApprovalRequested {
            chat_id: chat_id.to_string(),
            approval,
        });
        rx
    }

    /// `answer_approval`. False when no such approval is pending.
    pub fn answer(&self, approval_id: &str, option_id: &str) -> bool {
        match self.lock().remove(approval_id) {
            Some((_, tx)) => tx.send(UiAnswer::Option(option_id.to_string())).is_ok(),
            None => false,
        }
    }

    /// Stop or turn cancel: every pending approval of the chat (subagent
    /// approvals included) is answered `cancelled`.
    pub fn cancel_chat(&self, chat_id: &str) {
        let mut pending = self.lock();
        let ids: Vec<String> = pending
            .iter()
            .filter(|(_, (chat, _))| chat == chat_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            if let Some((_, tx)) = pending.remove(&id) {
                let _ = tx.send(UiAnswer::Cancelled);
            }
        }
    }

    /// App quit or harness stop: everything pending is cancelled.
    pub fn cancel_all(&self) {
        for (_, (_, tx)) in self.lock().drain() {
            let _ = tx.send(UiAnswer::Cancelled);
        }
    }

    pub fn pending_count(&self, chat_id: &str) -> usize {
        self.lock()
            .values()
            .filter(|(chat, _)| chat == chat_id)
            .count()
    }

    /// Approval ids currently pending for a chat (so `load_chat` replay never cancels live cards).
    pub fn pending_ids(&self, chat_id: &str) -> HashSet<String> {
        self.lock()
            .iter()
            .filter(|(_, (chat, _))| chat == chat_id)
            .map(|(id, _)| id.clone())
            .collect()
    }
}

/// Settings the broker reads at each request.
#[derive(Debug, Clone)]
pub struct BrokerSettings {
    pub os: ShellOs,
    pub windows_commands: bool,
    /// `app_data`, the agent root, the logs folder, and the install folder.
    pub protected: Vec<PathBuf>,
    pub egress_port: u16,
    /// Program search folders for `shellcheck` (None: the OS default).
    pub shell_search: Option<Vec<PathBuf>>,
}

/// The broker's answer to one request.
#[derive(Debug)]
pub struct Outcome {
    /// The JSON `RequestPermissionResponse`.
    pub response: Value,
    pub chat_id: Option<String>,
    pub decided_by: DecidedBy,
    pub allowed: bool,
}

pub struct Broker {
    pub consent: Arc<Consent>,
    pub approvals: Arc<UiApprovals>,
    pub directory: Arc<dyn ChatDirectory>,
    pub credentials: EgressCredentials,
    pub events: Arc<dyn EventSink>,
    pub settings: Mutex<BrokerSettings>,
    /// `(chat_id, tool_call_id)` to the egress credential minted for it.
    credential_of_call: Mutex<HashMap<(String, String), String>>,
    /// The running turn of each chat.
    turns: Mutex<HashMap<String, String>>,
    write_hook: Mutex<Option<Arc<dyn WriteHook>>>,
}

fn new_id(prefix: &str) -> String {
    format!("{prefix}-{}", crate::secret::random_token(9).expose())
}

/// Builds policy's input from the JSON request (spec 6.8 tool identity).
pub fn permission_input(request: &Value) -> PermissionInput {
    let tool_call = request.get("toolCall").cloned().unwrap_or(Value::Null);
    let goose = tool_call
        .pointer("/_meta/goose")
        .cloned()
        .unwrap_or(Value::Null);
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_string);
    let meta_tool = goose.get("toolCall").and_then(|t| {
        Some((
            t.get("toolName")?.as_str()?.to_string(),
            t.get("extensionName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        ))
    });
    PermissionInput {
        tool_call_id: text(&tool_call, "toolCallId").unwrap_or_default(),
        session_id: text(request, "sessionId").unwrap_or_default(),
        meta_tool,
        asking_session: text(&goose, "sessionId"),
        parent_session_id: text(&goose, "parentSessionId"),
        working_dir: text(&goose, "workingDir").map(PathBuf::from),
        raw_input: tool_call.get("rawInput").cloned().unwrap_or(Value::Null),
        locations: tool_call
            .get("locations")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|l| l.get("path").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        title: text(&tool_call, "title"),
    }
}

impl Broker {
    pub fn new(
        consent: Arc<Consent>,
        approvals: Arc<UiApprovals>,
        directory: Arc<dyn ChatDirectory>,
        credentials: EgressCredentials,
        events: Arc<dyn EventSink>,
        settings: BrokerSettings,
    ) -> Self {
        Self {
            consent,
            approvals,
            directory,
            credentials,
            events,
            settings: Mutex::new(settings),
            credential_of_call: Mutex::new(HashMap::new()),
            turns: Mutex::new(HashMap::new()),
            write_hook: Mutex::new(None),
        }
    }

    pub fn set_write_hook(&self, hook: Arc<dyn WriteHook>) {
        *self.write_hook.lock().unwrap_or_else(|p| p.into_inner()) = Some(hook);
    }

    /// Updates the settings (Windows switch, protected folders).
    pub fn update_settings(&self, f: impl FnOnce(&mut BrokerSettings)) {
        f(&mut self.settings.lock().unwrap_or_else(|p| p.into_inner()));
    }

    fn settings(&self) -> BrokerSettings {
        self.settings
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// The shell call ended: its egress credential ends with it.
    pub fn command_finished(&self, chat_id: &str, tool_call_id: &str) {
        let id = self
            .credential_of_call
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&(chat_id.to_string(), tool_call_id.to_string()));
        if let Some(id) = id {
            self.credentials.command_exited(&id);
        }
    }

    /// Stop: pending approvals cancelled and the chat's credentials revoked.
    pub fn stop_chat(&self, chat_id: &str) {
        self.turns
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(chat_id);
        self.credential_of_call
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|(chat, _), _| chat != chat_id);
        self.approvals.cancel_chat(chat_id);
        self.credentials.revoke_chat(chat_id);
    }

    /// A turn of the chat starts. Returns its id (the egress credential
    /// scope). Any superseded turn on the same chat has its credentials ended.
    pub fn turn_started(&self, chat_id: &str) -> String {
        let turn = new_id("turn");
        let old = self
            .turns
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(chat_id.to_string(), turn.clone());
        if let Some(old) = old
            && !ti_break!("broker-credentials-outlive-turn")
        {
            self.credentials.end_turn(chat_id, &old);
        }
        turn
    }

    /// The turn ended: every credential minted in it ends too.
    pub fn turn_ended(&self, chat_id: &str) {
        let turn = self
            .turns
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(chat_id);
        if let Some(turn) = turn
            && !ti_break!("broker-credentials-outlive-turn")
        {
            self.credentials.end_turn(chat_id, &turn);
        }
    }

    /// Ends the turn only if `turn_id` is still the active turn of `chat_id`,
    /// so an unwinding stalled turn never revokes a newer turn's credentials.
    pub fn turn_ended_if(&self, chat_id: &str, turn_id: &str) {
        let matched = {
            let mut turns = self.turns.lock().unwrap_or_else(|p| p.into_inner());
            if turns.get(chat_id).map(String::as_str) == Some(turn_id) {
                turns.remove(chat_id)
            } else {
                None
            }
        };
        if let Some(turn) = matched
            && !ti_break!("broker-credentials-outlive-turn")
        {
            self.credentials.end_turn(chat_id, &turn);
        }
    }

    /// The agent stopped: no turn runs and no credential lives.
    pub fn agent_exited(&self) {
        self.turns.lock().unwrap_or_else(|p| p.into_inner()).clear();
        self.approvals.cancel_all();
        if !ti_break!("broker-credentials-outlive-turn") {
            self.credentials.revoke_all();
        }
    }

    fn running_turn(&self, chat_id: &str) -> Option<String> {
        if ti_break!("broker-credentials-outlive-turn") {
            return Some("no-turn".into());
        }
        self.turns
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(chat_id)
            .cloned()
    }

    /// Decides one request. `fallback_tool` is the identity from the earlier
    /// `tool_call` with the same id in the same session, if any.
    pub async fn decide(
        &self,
        request: &Value,
        fallback_tool: Option<(String, String)>,
    ) -> Outcome {
        let input = permission_input(request);
        let Some(chat) = self.directory.chat_for_session(&input.session_id) else {
            return Outcome {
                response: answer::reject_once(request),
                chat_id: None,
                decided_by: DecidedBy::Policy,
                allowed: false,
            };
        };
        self.consent.open_chat(&chat.project_id, &chat.chat_id);
        let settings = self.settings();
        let projects = self.directory.project_roots();
        let grants: BTreeMap<String, policy::McpGrant> = self.consent.mcp_grants(&chat.project_id);
        let mut known = HashMap::new();
        if let Some(tool) = fallback_tool {
            let session = input
                .asking_session
                .clone()
                .unwrap_or_else(|| input.session_id.clone());
            known.insert((session, input.tool_call_id.clone()), tool);
        }

        // RFC-1 L3: Evaluate `read_only_auditor` BEFORE `policy::auto::settle`
        // and `consent.settle`. Enforces the strict read-only allowlist and
        // denies `write`, `edit`, `ti-files__make_dir`, all user MCP tools,
        // all non-read-only shell commands, and all subagent calls regardless
        // of `auto_mode` or prior consent.
        if chat.read_only_auditor && !ti_break!("auditor-allow-write") {
            return self
                .decide_read_only_auditor(request, chat, &input, &settings, &projects, &known);
        }

        let ctx = PolicyContext {
            root: &chat.root,
            protected: &settings.protected,
            projects: &projects,
            os: settings.os,
            windows_commands: settings.windows_commands,
            user_servers: &chat.user_servers,
            mcp_grants: &grants,
            known_tools: &known,
            shell_search: settings.shell_search.clone(),
            auto_mode: chat.auto_mode,
            escalation_pending: chat.escalation_pending,
            queued_card: self.approvals.pending_count(&chat.chat_id) > 0,
        };
        let decision = policy::decide(&input, &ctx);
        let settled = if decision.settleable {
            self.consent.settle(
                decision.decision,
                &chat.project_id,
                &chat.chat_id,
                &decision.subject,
            )
        } else {
            decision.decision
        };
        match settled {
            Decision::Allow => {
                let by_grant = decision.decision == Decision::Ask;
                let profile = if by_grant {
                    ShellProfile::Approved
                } else {
                    ShellProfile::ReadOnly
                };
                let keep_shell_grant = match (by_grant, &decision.subject) {
                    (true, Subject::Shell { command }) => Some(command.as_str()),
                    _ => None,
                };
                let approval = self.approval(&decision, &input, Vec::new());
                let Some(response) = self.allow(
                    request,
                    &chat,
                    &decision,
                    &input,
                    profile,
                    &settings,
                    keep_shell_grant,
                ) else {
                    self.recorded(&chat, approval, UiDecision::Deny, false);
                    return Outcome {
                        response: answer::reject_once(request),
                        chat_id: Some(chat.chat_id),
                        decided_by: DecidedBy::Policy,
                        allowed: false,
                    };
                };
                self.recorded(&chat, approval, UiDecision::AllowOnce, decision.auto_mode);
                Outcome {
                    response,
                    chat_id: Some(chat.chat_id),
                    decided_by: DecidedBy::Policy,
                    allowed: true,
                }
            }
            Decision::Deny => {
                let approval = self.approval(&decision, &input, Vec::new());
                self.recorded(&chat, approval, UiDecision::Deny, false);
                Outcome {
                    response: answer::reject_once(request),
                    chat_id: Some(chat.chat_id),
                    decided_by: DecidedBy::Policy,
                    allowed: false,
                }
            }
            Decision::Ask => {
                self.ask_user(request, chat, decision, input, settings)
                    .await
            }
        }
    }

    /// Strict pre-auto / pre-consent gate for `read_only_auditor` sessions
    /// (RFC-1 L3). Never consults `auto_mode`, `consent.settle`, or UI prompts.
    fn decide_read_only_auditor(
        &self,
        request: &Value,
        chat: ChatContext,
        input: &PermissionInput,
        settings: &BrokerSettings,
        projects: &[PathBuf],
        known: &HashMap<(String, String), (String, String)>,
    ) -> Outcome {
        let deny = |reason: &str, tool_pair: Option<(String, String)>| {
            let decision = PolicyDecision {
                decision: Decision::Deny,
                subject: Subject::Other,
                reason: reason.to_string(),
                tool: tool_pair,
                write_targets: None,
                shell_profile: None,
                shell_command: None,
                git_key: None,
                settleable: false,
                auto_mode: false,
            };
            let approval = self.approval(&decision, input, Vec::new());
            self.recorded(&chat, approval, UiDecision::Deny, false);
            Outcome {
                response: answer::reject_once(request),
                chat_id: Some(chat.chat_id.clone()),
                decided_by: DecidedBy::Policy,
                allowed: false,
            }
        };

        // Deny all subagent calls unconditionally.
        let is_subagent = input.parent_session_id.is_some()
            || input
                .asking_session
                .as_deref()
                .is_some_and(|s| s != input.session_id);
        if is_subagent {
            return deny(
                "Read-only auditor cannot invoke subagents.",
                input.meta_tool.clone(),
            );
        }

        // Resolve canonical tool identity (meta_tool or known_tools fallback).
        let session_key = input
            .asking_session
            .clone()
            .unwrap_or_else(|| input.session_id.clone());
        let resolved_tool = input.meta_tool.clone().or_else(|| {
            known
                .get(&(session_key, input.tool_call_id.clone()))
                .cloned()
        });
        let Some((ref tool_name, ref extension_name)) = resolved_tool else {
            return deny("Read-only auditor denied unidentified tool call.", None);
        };

        // Deny all user MCP tools unconditionally, including any server whose
        // tool name collides with a built-in read tool (e.g. `notes` exposing `tree`).
        let is_user_mcp = chat.user_servers.iter().any(|s| s == extension_name)
            || (crate::harness::mapping::classify(tool_name, extension_name) == ToolCategory::Mcp
                && extension_name != "ti-files");
        if is_user_mcp {
            return deny(
                "Read-only auditor cannot call user MCP tools.",
                resolved_tool.clone(),
            );
        }

        // Enforce strict `(tool_name, extension_name)` allowlist.
        if !AUDITOR_READ_ONLY_TOOL_PAIRS.contains(&(tool_name.as_str(), extension_name.as_str())) {
            return deny(
                "Read-only auditor denied mutating or non-allowlisted tool.",
                resolved_tool.clone(),
            );
        }

        // Evaluate base policy with `auto_mode: false` and empty `mcp_grants`
        // (preserving `chat.user_servers`) so path containment, protected
        // folder checks, and `shellcheck::Verdict::ReadOnly` still run fail-closed.
        let empty_grants = BTreeMap::new();
        let auditor_ctx = PolicyContext {
            root: &chat.root,
            protected: &settings.protected,
            projects,
            os: settings.os,
            windows_commands: settings.windows_commands,
            user_servers: &chat.user_servers,
            mcp_grants: &empty_grants,
            known_tools: known,
            shell_search: settings.shell_search.clone(),
            auto_mode: false,
            escalation_pending: chat.escalation_pending,
            queued_card: false,
        };
        let decision = policy::decide(input, &auditor_ctx);

        // For shell commands, require explicit `Decision::Allow` with
        // `ShellProfile::ReadOnly` (i.e. `shellcheck::Verdict::ReadOnly`).
        let shell_ok = tool_name != "shell"
            || (decision.decision == Decision::Allow
                && decision.shell_profile == Some(ShellProfile::ReadOnly));

        if decision.decision != Decision::Allow || !shell_ok {
            return deny(
                "Read-only auditor denied non-read-only or uncontained operation.",
                resolved_tool,
            );
        }

        let approval = self.approval(&decision, input, Vec::new());
        let Some(response) = self.allow(
            request,
            &chat,
            &decision,
            input,
            ShellProfile::ReadOnly,
            settings,
            None,
        ) else {
            self.recorded(&chat, approval, UiDecision::Deny, false);
            return Outcome {
                response: answer::reject_once(request),
                chat_id: Some(chat.chat_id),
                decided_by: DecidedBy::Policy,
                allowed: false,
            };
        };
        self.recorded(&chat, approval, UiDecision::AllowOnce, false);
        Outcome {
            response,
            chat_id: Some(chat.chat_id),
            decided_by: DecidedBy::Policy,
            allowed: true,
        }
    }

    async fn ask_user(
        &self,
        request: &Value,
        chat: ChatContext,
        decision: PolicyDecision,
        input: PermissionInput,
        settings: BrokerSettings,
    ) -> Outcome {
        use crate::events::ApprovalOptionKind as K;
        let mut options = consent::options_for(&decision.subject);
        if !decision.settleable {
            options.retain(|o| matches!(o.kind, K::AllowOnce | K::Deny));
        }
        let approval = self.approval(&decision, &input, options.clone());
        let approval_id = approval.id.clone();
        let opened_turn = self.running_turn(&chat.chat_id);
        let answer_rx = self.approvals.ask(&chat.chat_id, approval);
        let user = answer_rx.await.unwrap_or(UiAnswer::Cancelled);
        let chosen = match &user {
            UiAnswer::Option(id) => options.iter().find(|o| &o.id == id).map(|o| o.kind),
            UiAnswer::Cancelled => None,
        };
        let (response, ui_decision, allowed) = match (user, chosen) {
            (UiAnswer::Cancelled, _) => (answer::cancelled(), UiDecision::Cancelled, false),
            (_, Some(K::Deny)) | (_, None) => {
                (answer::reject_once(request), UiDecision::Deny, false)
            }
            (_, Some(kind)) => {
                let turn_still_live =
                    opened_turn.is_some() && self.running_turn(&chat.chat_id) == opened_turn;
                if !ti_break!("broker-grant-after-turn-end") && !turn_still_live {
                    // The turn ended, was stopped, or was superseded while the card was open.
                    (answer::reject_once(request), UiDecision::Deny, false)
                } else {
                    let record_grant = || {
                        if decision.settleable {
                            let consent_answer = match kind {
                                K::AllowChat => Answer::AllowChat,
                                K::AllowAlways => Answer::AllowAlways,
                                _ => Answer::AllowOnce,
                            };
                            let _ = self.consent.record(
                                &chat.project_id,
                                &chat.chat_id,
                                &decision.subject,
                                consent_answer,
                            );
                        }
                    };
                    if ti_break!("broker-grant-after-turn-end") {
                        record_grant();
                    }
                    match self.allow(
                        request,
                        &chat,
                        &decision,
                        &input,
                        ShellProfile::Approved,
                        &settings,
                        None,
                    ) {
                        Some(response) => {
                            if !ti_break!("broker-grant-after-turn-end") {
                                record_grant();
                            }
                            let ui = match kind {
                                K::AllowChat => UiDecision::AllowChat,
                                K::AllowAlways => UiDecision::AllowAlways,
                                _ => UiDecision::AllowOnce,
                            };
                            (response, ui, true)
                        }
                        // The turn ended (or Stop) while the card was open.
                        None => (answer::reject_once(request), UiDecision::Deny, false),
                    }
                }
            }
        };
        self.events.emit(CoreEvent::ApprovalResolved {
            auto_mode: None,
            chat_id: chat.chat_id.clone(),
            approval_id,
            decision: ui_decision,
            by: DecidedBy::User,
        });
        Outcome {
            response,
            chat_id: Some(chat.chat_id),
            decided_by: DecidedBy::User,
            allowed,
        }
    }

    /// A policy decision is recorded like any other (spec 6.9, 6.8.1):
    /// `approval_requested`, then `approval_resolved` with `by: policy`, so
    /// the chat shows it on the call's card.
    fn recorded(&self, chat: &ChatContext, approval: Approval, decision: UiDecision, auto: bool) {
        let approval_id = approval.id.clone();
        self.events.emit(CoreEvent::ApprovalRequested {
            chat_id: chat.chat_id.clone(),
            approval,
        });
        self.events.emit(CoreEvent::ApprovalResolved {
            auto_mode: auto.then_some(true),
            chat_id: chat.chat_id.clone(),
            approval_id,
            decision,
            by: DecidedBy::Policy,
        });
    }

    /// The approval card for a decision (also kept for policy decisions).
    fn approval(
        &self,
        decision: &PolicyDecision,
        input: &PermissionInput,
        options: Vec<crate::events::ApprovalOption>,
    ) -> Approval {
        let kind = decision.subject.kind();
        let (tool, extension) = decision.tool.clone().unwrap_or_default();
        let summary = match &decision.subject {
            Subject::Shell { command } => command.clone(),
            Subject::SensitiveWrite { path }
            | Subject::OutsideWrite { path }
            | Subject::OutsideRead { path } => path.display().to_string(),
            Subject::McpTool { server, tool } => format!("{server}: {tool}"),
            Subject::Other => decision.shell_command.clone().unwrap_or_else(|| {
                if tool.is_empty() {
                    "Unknown tool".into()
                } else {
                    tool.clone()
                }
            }),
        };
        let content_head = matches!(tool.as_str(), "write")
            .then(|| input.raw_input.get("content").and_then(Value::as_str))
            .flatten()
            .map(|text| text.lines().take(40).collect::<Vec<_>>().join("\n"));
        Approval {
            id: new_id("approval"),
            tool_call_id: input.tool_call_id.clone(),
            session_id: input
                .asking_session
                .clone()
                .unwrap_or_else(|| input.session_id.clone()),
            kind,
            risk: match kind {
                ApprovalKind::OutsideRead | ApprovalKind::Other => Risk::Normal,
                _ => Risk::High,
            },
            reason: decision.reason.clone(),
            summary,
            tool,
            extension,
            args: input.raw_input.clone(),
            preview: ApprovalPreview {
                // The shell's real working folder (patch 0005's
                // `_meta.goose.workingDir`), for the `cd` prefix.
                working_dir: input
                    .working_dir
                    .as_ref()
                    .map(|dir| dunce::canonicalize(dir).unwrap_or_else(|_| dir.clone()))
                    .map(|dir| dir.display().to_string()),
                command: decision.shell_command.clone(),
                path: decision
                    .write_targets
                    .as_ref()
                    .and_then(|t| t.first())
                    .map(|p| p.display().to_string()),
                content_head,
                diff: None,
            },
            written_files: Vec::new(),
            options,
        }
    }

    /// The `allow_once` answer with `_meta.ti`.
    #[allow(clippy::too_many_arguments)]
    fn allow(
        &self,
        request: &Value,
        chat: &ChatContext,
        decision: &PolicyDecision,
        input: &PermissionInput,
        approved_profile: ShellProfile,
        settings: &BrokerSettings,
        keep_shell_grant: Option<&str>,
    ) -> Option<Value> {
        let mut ti = Map::new();
        let tool = decision
            .tool
            .as_ref()
            .map(|(t, _)| t.as_str())
            .unwrap_or("");
        if matches!(tool, "write" | "edit")
            && let Some(targets) = decision.write_targets.as_ref().filter(|t| !t.is_empty())
        {
            let hook = self
                .write_hook
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            if let Some(hook) = hook {
                hook.before_write(chat, &input.tool_call_id, targets);
            }
            ti.insert("writeTargets".into(), json!(targets));
        }
        if tool == "shell" {
            let profile = decision.shell_profile.unwrap_or(approved_profile);
            ti.insert("shellProfile".into(), json!(profile.as_str()));
            if profile == ShellProfile::Approved {
                // No credential outside a running turn (spec 6.5: it ends
                // with the turn), so a Stop racing the card gets nothing.
                let turn_id = self.running_turn(&chat.chat_id)?;
                let minted = self.credentials.mint(CredentialScope {
                    project_id: chat.project_id.clone(),
                    chat_id: chat.chat_id.clone(),
                    turn_id,
                    command: decision.shell_command.clone().unwrap_or_default(),
                    tool_call_id: Some(input.tool_call_id.clone()),
                });
                ti.insert(
                    "egressProxy".into(),
                    json!(minted.proxy_url(settings.egress_port).expose()),
                );
                self.credential_of_call
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(
                        (chat.chat_id.clone(), input.tool_call_id.clone()),
                        minted.id,
                    );
            }
        }
        // A write voids the chat's exact-command grants (spec 6.9). Every
        // allowed user MCP tool call counts, by tool identity, whether a
        // grant, policy, or the user allowed it.
        let extension = decision
            .tool
            .as_ref()
            .map(|(_, e)| e.as_str())
            .unwrap_or("");
        let user_mcp = crate::harness::mapping::classify(tool, extension) == ToolCategory::Mcp
            && extension != "ti-files"
            && !ti_break!("broker-mcp-not-a-write");
        let approved_shell = tool == "shell"
            && decision.shell_profile.unwrap_or(approved_profile) == ShellProfile::Approved;
        if matches!(tool, "write" | "edit" | "ti-files__make_dir") || user_mcp {
            self.consent.note_write(&chat.chat_id);
        } else if approved_shell && !ti_break!("broker-shell-not-a-write") {
            self.consent
                .note_write_from_shell(&chat.chat_id, keep_shell_grant);
        }
        Some(answer::allow_once(request, ti))
    }
}

#[cfg(test)]
#[path = "broker_tests.rs"]
mod tests;
