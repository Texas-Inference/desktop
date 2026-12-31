//! The recorder: every mapped ACP event goes through here (spec 9). It
//! stores the events of section 9.3 in the chat's own event file, forwards
//! the live ones to the UI, raises escalations from `ti-files__escalate`
//! (spec 9.4), reports the files the agent changed, runs the after-write
//! check (spec 6.13), tracks running processes, and keeps Goose's titles.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use serde_json::{Value, json};
use ti_pathguard::ProjectRoot;

use super::Shared;
use super::history::{self, body, body_of, role_of};
use crate::events::{
    AgentRef, ChangeKind, ChangeSource, ChangedPath, CoreEvent, Escalation, EscalationEvidence,
    EscalationOption, EscalationOptionKind, Process, StopReason, ToolCall,
};
use crate::harness::broker::{ChatContext, WriteHook};
use crate::harness::dispatch::AcpEventSink;
use crate::harness::mapping::AcpEvent;
use crate::store::snapshots;

/// Per chat facts the recorder keeps while the app runs.
#[derive(Default)]
pub(crate) struct ChatFacts {
    /// Tool call id to the call (for results, escalations, and roles).
    pub calls: HashMap<String, ToolCall>,
    /// Snapshots and created files of each write call (from the hook).
    pub writes: HashMap<String, WriteRecord>,
    pub processes: Vec<Process>,
    pub last_usage: Option<(u32, u32)>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct WriteRecord {
    pub snapshots: Vec<(PathBuf, String)>,
    pub created: Vec<PathBuf>,
    pub targets: Vec<PathBuf>,
}

pub(crate) struct Recorder(pub Weak<Shared>);

fn escalation_options() -> Vec<EscalationOption> {
    vec![
        EscalationOption {
            id: "approve".into(),
            label: "Approve recommendation".into(),
            kind: EscalationOptionKind::Approve,
        },
        EscalationOption {
            id: "reply".into(),
            label: "Reply with another instruction".into(),
            kind: EscalationOptionKind::Reply,
        },
        EscalationOption {
            id: "stop".into(),
            label: "Stop the task".into(),
            kind: EscalationOptionKind::Stop,
        },
    ]
}

/// At most `cap` characters.
pub(crate) fn capped(text: &str, cap: usize) -> String {
    text.chars().take(cap).collect()
}

fn strings(value: Option<&Value>, count: usize, cap: usize) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(|s| capped(s, cap)))
            .take(count)
            .collect(),
        _ => Vec::new(),
    }
}

/// Write contents above this size are stored as a hash and a size
/// (audit m5).
pub const STORED_CONTENT_CAP: usize = 64 * 1024;

/// Replaces a large `content` argument with its SHA-256 and size.
pub(crate) fn shrink_args(args: &mut Value) {
    if let Some(Value::String(content)) = args.get("content")
        && content.len() > STORED_CONTENT_CAP
    {
        use sha2::Digest;
        let hash: String = sha2::Sha256::digest(content.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let size = content.len();
        args["content"] = json!({ "sha256": hash, "size": size });
    }
}

/// True when a shell command names a file whose name suggests secrets
/// (audit M1).
pub(crate) fn command_names_secret(command: &str) -> bool {
    match shell_words::split(command) {
        Ok(tokens) => tokens.iter().any(|t| {
            let value = t.split_once('=').map(|(_, v)| v).unwrap_or(t);
            snapshots::is_secret_name(std::path::Path::new(value))
                || snapshots::is_secret_name(std::path::Path::new(t))
        }),
        // Unreadable: treat as naming one.
        Err(_) => true,
    }
}

/// The `escalation_requested` payload of an escalate call (spec 9.4).
pub(crate) fn escalation_of(call: &ToolCall, role: &str) -> Escalation {
    let args = &call.args;
    let text = |key: &str| args.get(key).and_then(Value::as_str).map(str::to_string);
    Escalation {
        id: format!("esc-{}", crate::ulid::new().to_lowercase()),
        tool_call_id: Some(call.id.clone()),
        agent: AgentRef {
            session_id: call.session_id.clone(),
            role: role.to_string(),
        },
        title: capped(
            &text("title").unwrap_or_else(|| "Needs a decision".into()),
            120,
        ),
        failed: capped(&text("failed").unwrap_or_default(), 300),
        evidence: EscalationEvidence {
            command: text("command").map(|c| capped(&c, 2000)),
            working_dir: call.working_dir.clone(),
            exit_code: args
                .get("exitCode")
                .and_then(Value::as_i64)
                .map(|n| n as i32),
            lines: strings(args.get("lines"), 20, 300),
            test: text("test").map(|t| capped(&t, 300)),
        },
        tried: strings(args.get("tried"), 5, 200),
        recommendation: capped(&text("recommendation").unwrap_or_default(), 400),
        options: escalation_options(),
    }
}

impl Recorder {
    fn shared(&self) -> Option<Arc<Shared>> {
        self.0.upgrade()
    }
}

impl Shared {
    /// The role of the agent that made `call`: Lead for a main session, the
    /// delegate's `Role:` line for a subagent.
    fn role_for(&self, chat_id: &str, call: &ToolCall) -> String {
        let Some(parent) = &call.parent_id else {
            return "Lead".into();
        };
        let facts = self.facts.lock().unwrap_or_else(|p| p.into_inner());
        facts
            .get(chat_id)
            .and_then(|f| f.calls.get(parent))
            .and_then(|delegate| delegate.args.get("instructions"))
            .and_then(Value::as_str)
            .map(role_of)
            .unwrap_or("Subagent")
            .to_string()
    }

    fn with_facts<R>(&self, chat_id: &str, f: impl FnOnce(&mut ChatFacts) -> R) -> R {
        let mut facts = self.facts.lock().unwrap_or_else(|p| p.into_inner());
        f(facts.entry(chat_id.to_string()).or_default())
    }

    /// Records one live event: stores it (when it is a stored kind) and
    /// forwards it to the UI.
    pub(crate) fn record(&self, mut event: CoreEvent) {
        if let CoreEvent::ToolCall { call, .. } = &mut event {
            shrink_args(&mut call.args);
        }
        let stopped_chat = match &event {
            CoreEvent::TurnEnded { chat_id, .. } if self.clear_running_on_turn_end(chat_id) => {
                Some(chat_id.clone())
            }
            _ => None,
        };
        let chat_id = chat_of(&event);
        if let (Some(chat_id), Some(kind)) = (chat_id.as_deref(), history::stored_kind(&event)) {
            let mut stored = body_of(&event);
            if kind == "tool_result" {
                self.decorate_result(chat_id, &mut stored);
            }
            self.store(chat_id, kind, stored);
        }
        self.ui.emit(event);
        if let Some(chat_id) = stopped_chat {
            self.emit_chat(&chat_id);
        }
    }

    fn decorate_result(&self, chat_id: &str, stored: &mut serde_json::Map<String, Value>) {
        let call_id = stored
            .get("toolCallId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let (call, write) = self.with_facts(chat_id, |f| {
            (
                f.calls.get(&call_id).cloned(),
                f.writes.get(&call_id).cloned(),
            )
        });
        if let Some(write) = write {
            stored.insert(
                "snapshots".into(),
                json!(
                    write
                        .snapshots
                        .iter()
                        .map(|(path, id)| json!({ "path": path, "id": id, "after": snapshots::hash_file(path) }))
                        .collect::<Vec<_>>()
                ),
            );
            stored.insert("created".into(), json!(write.created));
        }
        // Output of a command that names a secret file is never stored.
        if let Some(call) = &call
            && call.tool == "shell"
            && call
                .args
                .get("command")
                .and_then(Value::as_str)
                .is_some_and(command_names_secret)
            && !ti_break!("store-secret-shell-output")
            && let Some(Value::Object(result)) = stored.get_mut("result")
        {
            result.insert(
                "text".into(),
                json!("[output not stored: the command names a file that may hold secrets]"),
            );
        }
        // Reads of secret files are stored as `[content not stored]`.
        if let Some(call) = call
            && call.category == crate::events::ToolCategory::Read
        {
            let mut paths = Vec::new();
            crate::policy::extract_paths(&call.args, &mut paths);
            if paths
                .iter()
                .any(|p| snapshots::is_secret_name(std::path::Path::new(p)))
                && let Some(Value::Object(result)) = stored.get_mut("result")
            {
                result.insert("text".into(), json!("[content not stored]"));
            }
        }
    }

    /// Appends one line to the chat's event file. A failure shows the
    /// unsaved banner once, and the line waits in memory.
    pub(crate) fn store(&self, chat_id: &str, kind: &str, body: serde_json::Map<String, Value>) {
        if self.is_chat_deleted(chat_id) {
            return;
        }
        let Some((project_id, root)) = self.chat_location(chat_id) else {
            return;
        };
        if let Err(failure) = self.chats.append(&project_id, &root, chat_id, kind, body) {
            let first = self
                .failing
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(chat_id.to_string());
            if first {
                self.ui.emit(CoreEvent::Error {
                    chat_id: Some(chat_id.to_string()),
                    code: "history_unsaved".into(),
                    message: format!(
                        "Chat history could not be saved to {}: {}. Retrying.",
                        failure.path.display(),
                        failure.error
                    ),
                });
            }
        }
    }

    fn on_tool_call(&self, chat_id: &str, call: &ToolCall) {
        self.with_facts(chat_id, |f| {
            f.calls.insert(call.id.clone(), call.clone());
        });
    }

    /// An escalate call that completed (policy checked its schema) becomes
    /// `escalation_requested`, kept in HMAC'd app data (audit B2, M4).
    fn on_escalate_done(&self, chat_id: &str, tool_call_id: &str) {
        let Some(call) = self.with_facts(chat_id, |f| f.calls.get(tool_call_id).cloned()) else {
            return;
        };
        let role = self.role_for(chat_id, &call);
        let escalation = escalation_of(&call, &role);
        self.trusted.add_escalation(
            &escalation.id,
            crate::store::trusted::PendingEscalation {
                chat_id: chat_id.to_string(),
                title: escalation.title.clone(),
                recommendation: escalation.recommendation.clone(),
            },
        );
        self.record(CoreEvent::EscalationRequested {
            chat_id: chat_id.to_string(),
            escalation,
        });
    }

    /// The after-write check (spec 6.13): a tripwire that patch 0007 should
    /// never trip. Each location Goose reports must lie in the project by
    /// its text (no disk lookup, so a link swapped in by another process
    /// after the write cannot fake an escape), and each target the core
    /// approved must not have become a hard link while no link sits on its
    /// path.
    fn after_write(&self, chat_id: &str, tool_call_id: &str, locations: &[String]) {
        let Some((project_id, root)) = self.chat_location(chat_id) else {
            return;
        };
        let Ok(project_root) = ProjectRoot::open(&root) else {
            return;
        };
        let record = self.with_facts(chat_id, |f| f.writes.get(tool_call_id).cloned());
        let mut escaped = false;
        let mut changed: Vec<ChangedPath> = Vec::new();
        let mut paths: Vec<PathBuf> = locations
            .iter()
            .map(|l| ti_pathguard::normalize_lexically(&root.join(l)))
            .collect();
        if let Some(record) = &record {
            for target in &record.targets {
                if !paths.contains(target) {
                    paths.push(target.clone());
                }
            }
        }
        for abs in paths {
            let Ok(rel) = abs.strip_prefix(project_root.path()) else {
                escaped = true;
                continue;
            };
            if rel.components().any(|c| {
                c.as_os_str()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(".texas-inference")
            }) {
                escaped = true;
                continue;
            }
            let mut current = project_root.path().to_path_buf();
            let mut linked = false;
            for part in rel.components() {
                current.push(part);
                if std::fs::symlink_metadata(&current).is_ok_and(|m| m.file_type().is_symlink()) {
                    linked = true;
                    break;
                }
            }
            if !linked
                && let Ok(facts) = ti_pathguard::identity::facts(&abs)
                && facts.links > 1
            {
                escaped = true;
            }
            let rel_text = rel.to_string_lossy().replace('\\', "/");
            if !rel_text.is_empty() && !changed.iter().any(|c| c.path == rel_text) {
                let created = record
                    .as_ref()
                    .is_some_and(|r| r.created.iter().any(|p| p == &abs));
                changed.push(ChangedPath {
                    path: rel_text,
                    kind: if !abs.exists() {
                        ChangeKind::Deleted
                    } else if created {
                        ChangeKind::Added
                    } else {
                        ChangeKind::Modified
                    },
                });
            }
        }
        if escaped {
            self.record(CoreEvent::Error {
                chat_id: Some(chat_id.to_string()),
                code: "write_outside_project".into(),
                message: "A file write left the project or changed identity after it was approved."
                    .into(),
            });
        }
        if !changed.is_empty() {
            self.ui.emit(CoreEvent::FilesChanged {
                project_id,
                paths: changed,
                source: ChangeSource::Agent,
                chat_id: Some(chat_id.to_string()),
            });
        }
    }

    fn processes_changed(&self, chat_id: &str) {
        let processes = self.with_facts(chat_id, |f| f.processes.clone());
        self.ui.emit(CoreEvent::ProcessesChanged {
            chat_id: chat_id.to_string(),
            processes,
        });
    }

    fn on_acp_event(&self, event: AcpEvent) {
        match event {
            AcpEvent::Core(core) => {
                match &core {
                    CoreEvent::ToolCall { chat_id, call } => {
                        let (chat_id, call) = (chat_id.clone(), call.clone());
                        self.record(core);
                        self.on_tool_call(&chat_id, &call);
                        return;
                    }
                    CoreEvent::Usage {
                        chat_id,
                        used,
                        size,
                    } => {
                        self.with_facts(chat_id, |f| f.last_usage = Some((*used, *size)));
                    }
                    CoreEvent::TurnEnded {
                        chat_id,
                        stop_reason,
                    } => {
                        if matches!(stop_reason, StopReason::Interrupted | StopReason::Stalled) {
                            self.store(
                                chat_id,
                                "interrupted",
                                body(&[("reason", json!(stop_reason))]),
                            );
                        }
                    }
                    _ => {}
                }
                self.record(core);
            }
            AcpEvent::Thought { chat_id, text } => {
                self.store(&chat_id, "thought", body(&[("text", json!(text))]));
            }
            AcpEvent::Title { chat_id, title } => self.goose_title(&chat_id, &title),
            AcpEvent::Running { .. } => {}
            AcpEvent::ShellProcess {
                chat_id,
                tool_call_id,
                pid,
                ..
            } => {
                self.with_facts(&chat_id, |f| {
                    let command = f
                        .calls
                        .get(&tool_call_id)
                        .and_then(|c| c.args.get("command"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    f.processes.push(Process {
                        pid,
                        tool_call_id: tool_call_id.clone(),
                        command,
                        started: crate::clock::now_rfc3339(),
                    });
                });
                self.processes_changed(&chat_id);
            }
            AcpEvent::ToolFinished {
                chat_id,
                tool_call_id,
                tool,
                locations,
                failed,
            } => {
                let had_process = self.with_facts(&chat_id, |f| {
                    let before = f.processes.len();
                    f.processes.retain(|p| p.tool_call_id != tool_call_id);
                    before != f.processes.len()
                });
                if had_process {
                    self.processes_changed(&chat_id);
                }
                if let Some((name, _)) = &tool
                    && !failed
                    && name == "ti-files__escalate"
                {
                    self.on_escalate_done(&chat_id, &tool_call_id);
                }
                if let Some((name, _)) = tool
                    && !failed
                    && matches!(name.as_str(), "write" | "edit" | "ti-files__make_dir")
                {
                    self.after_write(&chat_id, &tool_call_id, &locations);
                }
            }
        }
    }
}

fn chat_of(event: &CoreEvent) -> Option<String> {
    let value = serde_json::to_value(event).ok()?;
    value
        .get("chatId")
        .and_then(Value::as_str)
        .map(str::to_string)
}

impl AcpEventSink for Recorder {
    fn emit(&self, event: AcpEvent) {
        if let Some(shared) = self.shared() {
            shared.on_acp_event(event);
        }
    }

    fn agent_exiting(&self) -> u64 {
        self.shared()
            .map(|shared| shared.on_agent_exiting())
            .unwrap_or(0)
    }

    fn agent_exited(&self, exit_gen: u64) {
        if let Some(shared) = self.shared() {
            shared.on_agent_exited(exit_gen);
        }
    }

    fn session_invalidated(&self, chat_id: &str, session_id: &str) {
        if let Some(shared) = self.shared() {
            shared.invalidate_session(chat_id, session_id);
        }
    }
}

impl WriteHook for Recorder {
    fn before_write(&self, chat: &ChatContext, tool_call_id: &str, targets: &[PathBuf]) {
        let Some(shared) = self.shared() else {
            return;
        };
        let dir =
            crate::store::chats::chat_dir(shared.paths.app_data(), chat.root.path(), &chat.chat_id);
        let mut record = WriteRecord {
            targets: targets.to_vec(),
            ..WriteRecord::default()
        };
        for target in targets {
            if !target.exists() {
                record.created.push(target.clone());
                shared.trusted.record_write(
                    &chat.project_id,
                    target.clone(),
                    &chat.chat_id,
                    None,
                    true,
                );
                continue;
            }
            let snap = snapshots::take(chat.root.path(), &dir, target, tool_call_id)
                .ok()
                .flatten();
            shared.trusted.record_write(
                &chat.project_id,
                target.clone(),
                &chat.chat_id,
                snap.as_ref().map(|s| s.id.clone()),
                false,
            );
            if let Some(snap) = snap {
                record.snapshots.push((snap.path, snap.id));
            }
        }
        shared.with_facts(&chat.chat_id, |f| {
            let entry = f.writes.entry(tool_call_id.to_string()).or_default();
            entry.targets.extend(record.targets);
            entry.snapshots.extend(record.snapshots);
            entry.created.extend(record.created);
        });
    }
}
