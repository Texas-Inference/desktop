//! ACP to UI mapping (spec 9). The mapper reads `session/update`
//! notifications as JSON (so recorded frames feed it directly, UT-05) and
//! produces `CoreEvent`s plus a few facts the core keeps for itself.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::events::{
    CoreEvent, LiveChunk, Location, OutputStream, StopReason, Task, TaskState, ToolCall,
    ToolCategory, ToolResult, ToolStatus,
};

/// Live output kept per tool call (spec 9.2).
pub const LIVE_OUTPUT_CAP: usize = 1024 * 1024;
/// Result text kept per tool call (spec 6.10).
pub const RESULT_CAP: usize = 64 * 1024;

/// What the mapper produces.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum AcpEvent {
    /// Goes to the UI (and to the store, step 6).
    Core(CoreEvent),
    /// A finished thought block (stored as `thought`, spec 9.3).
    Thought { chat_id: String, text: String },
    /// `session_info_update.title` (stored as `chat_renamed` unless the user
    /// renamed the chat).
    Title { chat_id: String, title: String },
    /// `_meta.goose.activeRunId` set or cleared.
    Running { chat_id: String, running: bool },
    /// `_meta.ti.pid` and `_meta.ti.pgid` of a shell call (patch 0008).
    ShellProcess {
        chat_id: String,
        tool_call_id: String,
        pid: u32,
        pgid: Option<u32>,
    },
    /// A tool call completed or failed.
    ToolFinished {
        chat_id: String,
        tool_call_id: String,
        tool: Option<(String, String)>,
        failed: bool,
        locations: Vec<String>,
    },
}

/// Spec 9.1.
pub fn classify(tool: &str, extension: &str) -> ToolCategory {
    match tool {
        // The app's own failure tools (spec 9.1): compact rows, not MCP cards.
        "ti-files__note_recovery" | "ti-files__escalate" => ToolCategory::Other,
        "load_skill" | "load" => ToolCategory::Skill,
        "write" | "edit" | "ti-files__make_dir" => ToolCategory::File,
        "tree"
        | "analyze"
        | "read_image"
        | "ti-files__read_file"
        | "ti-files__list_files"
        | "ti-files__search_files" => ToolCategory::Read,
        "shell" => ToolCategory::Command,
        "delegate" => ToolCategory::Subagent,
        "todo__todo_write" => ToolCategory::Tasks,
        _ if tool
            .split_once("__")
            .is_some_and(|(server, _)| server == extension) =>
        {
            ToolCategory::Mcp
        }
        _ => ToolCategory::Other,
    }
}

/// Removes ANSI escape sequences (CSI, OSC, and two-byte escapes).
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for c in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\u{7}' {
                        break;
                    }
                    if c == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Spec 9.2 task markdown: `- [ ]` pending, `- [x]` done, `- [-]`, `- [~]`,
/// or `- [>]` in progress, other lines notes, indentation sets depth.
pub fn parse_tasks(markdown: &str) -> Vec<Task> {
    let mut tasks = Vec::new();
    for line in markdown.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let indent: usize = line
            .chars()
            .take_while(|c| c.is_whitespace())
            .map(|c| if c == '\t' { 2 } else { 1 })
            .sum();
        let depth = (indent / 2) as u32;
        let body = line.trim();
        let checkbox = ["- [", "* [", "+ ["]
            .iter()
            .find_map(|prefix| body.strip_prefix(prefix))
            .and_then(|rest| {
                let mut chars = rest.chars();
                let mark = chars.next()?;
                let rest = chars.as_str().strip_prefix(']')?;
                Some((mark, rest.trim()))
            });
        let (state, text) = match checkbox {
            Some((' ', text)) => (TaskState::Pending, text),
            Some(('x' | 'X', text)) => (TaskState::Done, text),
            Some(('-' | '~' | '>', text)) => (TaskState::InProgress, text),
            _ => (
                TaskState::Note,
                body.trim_start_matches(['-', '*', '+']).trim(),
            ),
        };
        tasks.push(Task {
            id: format!("t{}", tasks.len() + 1),
            text: text.to_string(),
            state,
            depth,
        });
    }
    tasks
}

#[derive(Default)]
struct Buffer {
    id: Option<String>,
    text: String,
}

/// The mapper state of one ACP connection.
#[derive(Default)]
pub struct Mapper {
    /// Goose session id to chat id (main sessions).
    chats: HashMap<String, String>,
    /// Subagent session id to its parent session id.
    subagent_parents: HashMap<String, String>,
    /// Subagent session id to the `delegate` tool call it belongs to.
    delegate_of_subagent: HashMap<String, String>,
    replaying: HashSet<String>,
    messages: HashMap<String, Buffer>,
    thoughts: HashMap<String, Buffer>,
    /// `(session, tool call id)` to `(tool, extension)`.
    tools: HashMap<(String, String), (String, String)>,
    live_bytes: HashMap<String, usize>,
    pids_seen: HashSet<String>,
    /// `delegate` calls still running, by the session that made them.
    pending_delegates: HashMap<String, HashSet<String>>,
    /// The working folder of each main session (its `session/new` cwd).
    cwds: HashMap<String, String>,
    /// Subagent calls known only from their permission requests (Goose does
    /// not forward a subagent's own notifications), by subagent session.
    synthesized: HashMap<String, Vec<String>>,
    next_id: u64,
}

fn text_of(content: &Value) -> Option<&str> {
    content.get("text").and_then(Value::as_str)
}

impl Mapper {
    pub fn new() -> Self {
        Self::default()
    }

    /// A main session belongs to this chat.
    pub fn register(&mut self, session_id: &str, chat_id: &str) {
        self.chats
            .insert(session_id.to_string(), chat_id.to_string());
    }

    /// The session's working folder. Subagents run in the project root
    /// (spec 6.8: `working_dir` is denied for `delegate`), which is their
    /// root session's folder.
    pub fn set_cwd(&mut self, session_id: &str, cwd: &str) {
        self.cwds.insert(session_id.to_string(), cwd.to_string());
    }

    /// The working folder of a session, main or subagent.
    pub fn cwd_of(&self, session_id: &str) -> Option<String> {
        self.cwds.get(&self.root_of(session_id)).cloned()
    }

    /// True when `session_id` is a registered main session or attributed subagent.
    pub fn is_known_session(&self, session_id: &str) -> bool {
        self.chats.contains_key(session_id) || self.subagent_parents.contains_key(session_id)
    }

    fn descendants_of(&self, root: &str) -> Vec<String> {
        let mut seen: HashSet<String> = HashSet::new();
        seen.insert(root.to_string());
        let mut out = Vec::new();
        loop {
            let before = seen.len();
            for (child, parent) in &self.subagent_parents {
                if seen.contains(parent) && seen.insert(child.clone()) {
                    out.push(child.clone());
                }
            }
            if seen.len() == before {
                break;
            }
        }
        out
    }

    fn close_synthesized(
        &mut self,
        sessions: &[String],
        chat: &str,
        status: ToolStatus,
        out: &mut Vec<AcpEvent>,
    ) {
        let mut closed: HashSet<String> = HashSet::new();
        for sub in sessions {
            self.pending_delegates.remove(sub);
            for child in self.synthesized.remove(sub).unwrap_or_default() {
                if closed.insert(child.clone()) {
                    out.push(AcpEvent::Core(CoreEvent::ToolUpdate {
                        chat_id: chat.to_string(),
                        tool_call_id: child,
                        status,
                        live_chunk: None,
                        result: None,
                        locations: None,
                        subagent_session_id: None,
                        pid: None,
                    }));
                }
            }
        }
    }

    /// Drops `session_id` and every descendant subagent and per-session entry.
    pub fn forget(&mut self, session_id: &str) {
        let mut sessions: HashSet<String> = self.descendants_of(session_id).into_iter().collect();
        sessions.insert(session_id.to_string());
        let mut call_ids: HashSet<String> = HashSet::new();
        for (sess, call_id) in self.tools.keys() {
            if sessions.contains(sess) {
                call_ids.insert(call_id.clone());
            }
        }
        for s in &sessions {
            self.chats.remove(s);
            self.subagent_parents.remove(s);
            self.delegate_of_subagent.remove(s);
            self.replaying.remove(s);
            self.messages.remove(s);
            self.thoughts.remove(s);
            self.cwds.remove(s);
            if let Some(calls) = self.pending_delegates.remove(s) {
                call_ids.extend(calls);
            }
            if let Some(calls) = self.synthesized.remove(s) {
                call_ids.extend(calls);
            }
        }
        self.tools.retain(|(s, _), _| !sessions.contains(s));
        self.delegate_of_subagent
            .retain(|s, call| !sessions.contains(s) && !call_ids.contains(call));
        for call_id in &call_ids {
            self.live_bytes.remove(call_id);
            self.pids_seen.remove(call_id);
        }
    }

    /// Drops all session state (after `ti-agent` exits/restarts).
    pub fn clear(&mut self) {
        self.chats.clear();
        self.subagent_parents.clear();
        self.delegate_of_subagent.clear();
        self.replaying.clear();
        self.messages.clear();
        self.thoughts.clear();
        self.tools.clear();
        self.live_bytes.clear();
        self.pids_seen.clear();
        self.pending_delegates.clear();
        self.cwds.clear();
        self.synthesized.clear();
    }

    /// While `session/load` replays history the UI gets nothing.
    pub fn set_replaying(&mut self, session_id: &str, replaying: bool) {
        if replaying {
            self.replaying.insert(session_id.to_string());
        } else {
            self.replaying.remove(session_id);
            self.messages.remove(session_id);
            self.thoughts.remove(session_id);
        }
    }

    /// True when `candidate == node` or `candidate` is an ancestor of `node`
    /// via `subagent_parents`. Iterative with a visited set so cycles terminate.
    fn is_ancestor(&self, candidate: &str, node: &str) -> bool {
        let mut current = node;
        let mut visited: HashSet<&str> = HashSet::new();
        while visited.insert(current) {
            if current == candidate {
                return true;
            }
            match self.subagent_parents.get(current) {
                Some(parent) => current = parent.as_str(),
                None => break,
            }
        }
        false
    }

    /// The chat of a session, main or subagent. Iterative and cycle-safe.
    pub fn chat_of(&self, session_id: &str) -> Option<String> {
        let mut current = session_id;
        let mut visited: HashSet<&str> = HashSet::new();
        while visited.insert(current) {
            if let Some(chat) = self.chats.get(current) {
                return Some(chat.clone());
            }
            current = self.subagent_parents.get(current)?.as_str();
        }
        None
    }

    /// The main session of a session (itself, or the root of a subagent).
    pub fn root_of(&self, session_id: &str) -> String {
        let mut current = session_id;
        let mut visited: HashSet<&str> = HashSet::new();
        while visited.insert(current) {
            match self.subagent_parents.get(current) {
                Some(parent) => current = parent.as_str(),
                None => break,
            }
        }
        current.to_string()
    }

    /// Records that `subagent` asks on behalf of `parent` (the request's own
    /// session) and returns the `delegate` card it belongs to, if its
    /// `subagentSessionId` is known yet. Refused (`Err`) when `subagent` is
    /// another chat's main session, belongs to another parent, or is new
    /// while `parent` has no `delegate` call running: a session id is only
    /// taken as a subagent of this chat when this chat's own delegate call
    /// made it.
    #[allow(clippy::result_unit_err)]
    pub fn attribute_subagent(
        &mut self,
        subagent: &str,
        parent: &str,
    ) -> Result<Option<String>, ()> {
        if subagent == parent {
            return Ok(None);
        }
        if ti_break!("mapping-trust-subagent-meta") {
            self.subagent_parents
                .insert(subagent.to_string(), parent.to_string());
            return Ok(self.delegate_of_subagent.get(subagent).cloned());
        }
        if self.chats.contains_key(subagent) {
            return Err(());
        }
        match self.subagent_parents.get(subagent) {
            Some(known) if known == parent || self.is_ancestor(parent, known) => {
                Ok(self.delegate_of_subagent.get(subagent).cloned())
            }
            Some(_) => Err(()),
            None => {
                let claimed: HashSet<String> =
                    self.delegate_of_subagent.values().cloned().collect();
                let own_running: Vec<String> = self
                    .pending_delegates
                    .get(parent)
                    .map(|calls| calls.iter().cloned().collect())
                    .unwrap_or_default();
                let own_unclaimed: Vec<String> = own_running
                    .iter()
                    .filter(|id| !claimed.contains(*id))
                    .cloned()
                    .collect();
                let desc_unclaimed: Vec<(String, String)> = self
                    .descendants_of(parent)
                    .into_iter()
                    .flat_map(|desc| {
                        self.pending_delegates
                            .get(&desc)
                            .into_iter()
                            .flatten()
                            .filter(|id| !claimed.contains(*id))
                            .map(|id| (desc.clone(), id.clone()))
                            .collect::<Vec<_>>()
                    })
                    .collect();
                if own_unclaimed.is_empty() && desc_unclaimed.len() == 1 {
                    let (actual_parent, only) = desc_unclaimed[0].clone();
                    self.subagent_parents
                        .insert(subagent.to_string(), actual_parent);
                    self.delegate_of_subagent
                        .insert(subagent.to_string(), only.clone());
                    return Ok(Some(only));
                }
                if own_running.is_empty() && desc_unclaimed.is_empty() {
                    return Err(());
                }
                self.subagent_parents
                    .insert(subagent.to_string(), parent.to_string());
                // With exactly one unclaimed delegate running, the subagent is
                // its. With several, it waits for the update that names it.
                if own_unclaimed.len() == 1 && desc_unclaimed.is_empty() {
                    let only = own_unclaimed[0].clone();
                    self.delegate_of_subagent
                        .insert(subagent.to_string(), only.clone());
                    return Ok(Some(only));
                }
                Ok(None)
            }
        }
    }

    /// A subagent's call seen only as a permission request becomes a
    /// `tool_call` nested under its `delegate` card (spec 9.2), once.
    pub fn subagent_call(&mut self, request: &Value) -> Option<AcpEvent> {
        let session = request.get("sessionId").and_then(Value::as_str)?;
        let tool_call = request.get("toolCall")?;
        let goose = tool_call.pointer("/_meta/goose")?;
        let asking = goose.get("sessionId").and_then(Value::as_str)?;
        if asking == session || !self.subagent_parents.contains_key(asking) {
            return None;
        }
        let id = tool_call
            .get("toolCallId")
            .and_then(Value::as_str)?
            .to_string();
        let key = (asking.to_string(), id.clone());
        if self.tools.contains_key(&key) {
            return None;
        }
        let tool = goose
            .pointer("/toolCall/toolName")
            .and_then(Value::as_str)?
            .to_string();
        let extension = goose
            .pointer("/toolCall/extensionName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.tools.insert(key, (tool.clone(), extension.clone()));
        if tool == "delegate" {
            self.pending_delegates
                .entry(asking.to_string())
                .or_default()
                .insert(id.clone());
        }
        self.synthesized
            .entry(asking.to_string())
            .or_default()
            .push(id.clone());
        let chat = self.chat_of(asking)?;
        let args = tool_call.get("rawInput").cloned().unwrap_or(Value::Null);
        Some(AcpEvent::Core(CoreEvent::ToolCall {
            chat_id: chat,
            call: ToolCall {
                working_dir: goose
                    .get("workingDir")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| self.cwd_of(asking)),
                id,
                category: classify(&tool, &extension),
                tool,
                extension,
                args,
                session_id: asking.to_string(),
                parent_id: self.delegate_of_subagent.get(asking).cloned(),
            },
        }))
    }

    /// Tool identities from `tool_call` notifications (the policy fallback).
    pub fn known_tools(&self) -> &HashMap<(String, String), (String, String)> {
        &self.tools
    }

    fn fresh_id(&mut self, prefix: &str) -> String {
        self.next_id += 1;
        format!("{prefix}-{}", self.next_id)
    }

    fn flush(&mut self, session: &str, chat: &str, out: &mut Vec<AcpEvent>) {
        if let Some(buffer) = self.messages.remove(session)
            && !buffer.text.is_empty()
        {
            out.push(AcpEvent::Core(CoreEvent::AssistantMessage {
                chat_id: chat.to_string(),
                message_id: buffer.id.unwrap_or_default(),
                text: buffer.text,
            }));
        }
        if let Some(buffer) = self.thoughts.remove(session)
            && !buffer.text.is_empty()
        {
            out.push(AcpEvent::Thought {
                chat_id: chat.to_string(),
                text: buffer.text,
            });
        }
    }

    /// Maps one `session/update` notification (its params as JSON).
    pub fn on_notification(&mut self, params: &Value) -> Vec<AcpEvent> {
        let mut out = Vec::new();
        let Some(session) = params.get("sessionId").and_then(Value::as_str) else {
            return out;
        };
        let session = session.to_string();
        let update = params.get("update").cloned().unwrap_or(Value::Null);
        let chat = match self.chat_of(&session) {
            Some(chat) => chat,
            None => {
                let Some(parent) = update
                    .pointer("/_meta/goose/parentSessionId")
                    .and_then(Value::as_str)
                else {
                    return out;
                };
                if self.attribute_subagent(&session, parent).is_err() {
                    return out;
                }
                let Some(chat) = self.chat_of(&session) else {
                    return out;
                };
                chat
            }
        };
        let kind = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or("");
        let replaying = self.replaying.contains(&session);
        match kind {
            "agent_message_chunk" | "agent_thought_chunk" => {
                if replaying {
                    return out;
                }
                let Some(text) = update.get("content").and_then(text_of) else {
                    return out;
                };
                let thought = kind == "agent_thought_chunk";
                let prefix = if thought { "thought" } else { "msg" };
                let needs_id = {
                    let map = if thought {
                        &self.thoughts
                    } else {
                        &self.messages
                    };
                    map.get(&session).is_none_or(|b| b.id.is_none())
                };
                let fresh = needs_id.then(|| self.fresh_id(prefix));
                let map = if thought {
                    &mut self.thoughts
                } else {
                    &mut self.messages
                };
                let buffer = map.entry(session.clone()).or_default();
                if let Some(id) = fresh {
                    buffer.id = Some(id);
                }
                buffer.text.push_str(text);
                let message_id = buffer.id.clone().unwrap_or_default();
                let event = if thought {
                    CoreEvent::ThoughtDelta {
                        chat_id: chat,
                        message_id,
                        text: text.to_string(),
                    }
                } else {
                    CoreEvent::AssistantDelta {
                        chat_id: chat,
                        message_id,
                        text: text.to_string(),
                    }
                };
                out.push(AcpEvent::Core(event));
            }
            "tool_call" => {
                let id = update
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let goose = update.pointer("/_meta/goose/toolCall");
                let tool = goose
                    .and_then(|t| t.get("toolName"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let extension = goose
                    .and_then(|t| t.get("extensionName"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if let Some(tool) = &tool {
                    self.tools.insert(
                        (session.clone(), id.clone()),
                        (tool.clone(), extension.clone()),
                    );
                    if tool == "delegate" && !replaying {
                        self.pending_delegates
                            .entry(session.clone())
                            .or_default()
                            .insert(id.clone());
                    }
                }
                if replaying {
                    return out;
                }
                self.flush(&session, &chat, &mut out);
                let tool = tool.unwrap_or_default();
                let args = update.get("rawInput").cloned().unwrap_or(Value::Null);
                let parent_id = self.delegate_of_subagent.get(&session).cloned();
                out.push(AcpEvent::Core(CoreEvent::ToolCall {
                    chat_id: chat.clone(),
                    call: ToolCall {
                        working_dir: self.cwd_of(&session),
                        id,
                        category: classify(&tool, &extension),
                        tool: tool.clone(),
                        extension,
                        args: args.clone(),
                        session_id: session.clone(),
                        parent_id,
                    },
                }));
                if tool == "todo__todo_write"
                    && let Some(content) = args.get("content").and_then(Value::as_str)
                {
                    out.push(AcpEvent::Core(CoreEvent::TasksUpdated {
                        chat_id: chat,
                        tasks: parse_tasks(content),
                    }));
                }
            }
            "tool_call_update" => {
                if replaying {
                    return out;
                }
                self.tool_update(&session, &chat, &update, &mut out);
            }
            "plan" => {
                if replaying {
                    return out;
                }
                let tasks = update
                    .get("entries")
                    .and_then(Value::as_array)
                    .map(|entries| {
                        entries
                            .iter()
                            .enumerate()
                            .map(|(i, entry)| Task {
                                id: format!("t{}", i + 1),
                                text: entry
                                    .get("content")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string(),
                                state: match entry.get("status").and_then(Value::as_str) {
                                    Some("completed") => TaskState::Done,
                                    Some("in_progress") => TaskState::InProgress,
                                    _ => TaskState::Pending,
                                },
                                depth: 0,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                out.push(AcpEvent::Core(CoreEvent::TasksUpdated {
                    chat_id: chat,
                    tasks,
                }));
            }
            "usage_update" => {
                if replaying {
                    return out;
                }
                let number = |key: &str| {
                    update
                        .get(key)
                        .and_then(Value::as_u64)
                        .map(|n| n.min(u64::from(u32::MAX)) as u32)
                        .unwrap_or(0)
                };
                out.push(AcpEvent::Core(CoreEvent::Usage {
                    chat_id: chat,
                    used: number("used"),
                    size: number("size"),
                }));
            }
            "session_info_update" => {
                if replaying {
                    return out;
                }
                if let Some(title) = update.get("title").and_then(Value::as_str) {
                    out.push(AcpEvent::Title {
                        chat_id: chat.clone(),
                        title: title.to_string(),
                    });
                }
                if let Some(run) = update
                    .pointer("/_meta/goose")
                    .and_then(|g| g.get("activeRunId"))
                {
                    out.push(AcpEvent::Running {
                        chat_id: chat,
                        running: !run.is_null(),
                    });
                }
            }
            // user_message_chunk, available_commands_update,
            // current_mode_update, config_option_update: ignored.
            _ => {}
        }
        out
    }

    fn tool_update(&mut self, session: &str, chat: &str, update: &Value, out: &mut Vec<AcpEvent>) {
        let id = update
            .get("toolCallId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let status = match update.get("status").and_then(Value::as_str) {
            Some("completed") => ToolStatus::Completed,
            Some("failed") => ToolStatus::Failed,
            Some("pending") => ToolStatus::Pending,
            _ => ToolStatus::InProgress,
        };
        let parent_meta = update
            .pointer("/_meta/goose/parentSessionId")
            .and_then(Value::as_str);
        let owner = match parent_meta {
            Some(p)
                if p != session
                    && self.is_known_session(p)
                    && self.root_of(p) == self.root_of(session) =>
            {
                p
            }
            _ => session,
        };
        let is_delegate = self
            .tools
            .get(&(owner.to_string(), id.clone()))
            .or_else(|| self.tools.get(&(session.to_string(), id.clone())))
            .is_some_and(|(tool, _)| tool == "delegate");
        // Extract `_meta.goose.subagentSessionId` (and `parentSessionId`) on
        // ALL tool_call_update statuses so parallel and nested subagents
        // attribute before completion.
        let subagent = update
            .pointer("/_meta/goose/subagentSessionId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .and_then(|sub| {
                // Only this session's own delegate call can name its subagent,
                // never another chat's main session or another chat's subagent,
                // and never a self-loop or ancestor cycle.
                let trusted = (is_delegate || ti_break!("mapping-trust-subagent-meta"))
                    && !self.chats.contains_key(&sub)
                    && !self.is_ancestor(&sub, owner)
                    && self.subagent_parents.get(&sub).is_none_or(|p| {
                        p == owner || p == session || self.root_of(p) == self.root_of(owner)
                    });
                if trusted {
                    self.delegate_of_subagent.insert(sub.clone(), id.clone());
                    self.subagent_parents.insert(sub.clone(), owner.to_string());
                    Some(sub)
                } else {
                    None
                }
            });
        let empty = |status| CoreEvent::ToolUpdate {
            chat_id: chat.to_string(),
            tool_call_id: id.clone(),
            status,
            live_chunk: None,
            result: None,
            locations: None,
            subagent_session_id: None,
            pid: None,
        };
        let notification = update.pointer("/_meta/toolNotification");
        if notification
            .and_then(|n| n.get("type"))
            .and_then(Value::as_str)
            == Some("live_output")
        {
            let chunks = notification
                .and_then(|n| n.pointer("/params/chunks"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut attached_subagent = subagent;
            for chunk in chunks {
                let text = strip_ansi(chunk.get("output").and_then(Value::as_str).unwrap_or(""));
                let used = self.live_bytes.entry(id.clone()).or_default();
                if *used >= LIVE_OUTPUT_CAP || text.is_empty() {
                    continue;
                }
                let room = LIVE_OUTPUT_CAP - *used;
                let text = truncate(&text, room).to_string();
                *used += text.len();
                let stream = if chunk.get("stream").and_then(Value::as_str) == Some("stderr") {
                    OutputStream::Stderr
                } else {
                    OutputStream::Stdout
                };
                let mut event = empty(ToolStatus::InProgress);
                if let CoreEvent::ToolUpdate {
                    live_chunk,
                    subagent_session_id,
                    ..
                } = &mut event
                {
                    *live_chunk = Some(LiveChunk { stream, text });
                    *subagent_session_id = attached_subagent.take();
                }
                out.push(AcpEvent::Core(event));
            }
            if let Some(sub) = attached_subagent {
                let mut event = empty(ToolStatus::InProgress);
                if let CoreEvent::ToolUpdate {
                    subagent_session_id,
                    ..
                } = &mut event
                {
                    *subagent_session_id = Some(sub);
                }
                out.push(AcpEvent::Core(event));
            }
            return;
        }
        if let Some(pid) = update.pointer("/_meta/ti/pid").and_then(Value::as_u64) {
            let pid = pid as u32;
            let pgid = update
                .pointer("/_meta/ti/pgid")
                .and_then(Value::as_u64)
                .map(|p| p as u32);
            if self.pids_seen.insert(id.clone()) {
                out.push(AcpEvent::ShellProcess {
                    chat_id: chat.to_string(),
                    tool_call_id: id.clone(),
                    pid,
                    pgid,
                });
                let mut event = empty(ToolStatus::InProgress);
                if let CoreEvent::ToolUpdate {
                    pid: slot,
                    subagent_session_id,
                    ..
                } = &mut event
                {
                    *slot = Some(pid);
                    *subagent_session_id = subagent;
                }
                out.push(AcpEvent::Core(event));
            } else if let Some(sub) = subagent {
                let mut event = empty(ToolStatus::InProgress);
                if let CoreEvent::ToolUpdate {
                    subagent_session_id,
                    ..
                } = &mut event
                {
                    *subagent_session_id = Some(sub);
                }
                out.push(AcpEvent::Core(event));
            }
            return;
        }
        match status {
            ToolStatus::Completed | ToolStatus::Failed => {
                let text = result_text(update.get("content"));
                let truncated = text.len() > RESULT_CAP;
                let text = truncate(&text, RESULT_CAP).to_string();
                let locations: Vec<String> = update
                    .get("locations")
                    .and_then(Value::as_array)
                    .map(|list| {
                        list.iter()
                            .filter_map(|l| l.get("path").and_then(Value::as_str))
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                if let Some(calls) = self.pending_delegates.get_mut(owner) {
                    calls.remove(&id);
                }
                if owner != session
                    && let Some(calls) = self.pending_delegates.get_mut(session)
                {
                    calls.remove(&id);
                }
                // The subagent's own calls (and nested descendants) end with its delegate.
                if is_delegate {
                    let mut subs: Vec<String> = self
                        .delegate_of_subagent
                        .iter()
                        .filter(|(_, call)| **call == id)
                        .map(|(sub, _)| sub.clone())
                        .collect();
                    // If no delegates remain pending for `owner`, close any
                    // unattributed subagents of `owner` (e.g., a failed delegate
                    // that never reported `subagentSessionId`).
                    let no_more_pending = self
                        .pending_delegates
                        .get(owner)
                        .is_none_or(HashSet::is_empty);
                    if no_more_pending {
                        for (sub, parent) in &self.subagent_parents {
                            if parent == owner
                                && !self.delegate_of_subagent.contains_key(sub)
                                && !subs.contains(sub)
                            {
                                subs.push(sub.clone());
                            }
                        }
                    }
                    let mut to_close = subs.clone();
                    for sub in &subs {
                        to_close.extend(self.descendants_of(sub));
                    }
                    self.close_synthesized(&to_close, chat, status, out);
                }
                self.live_bytes.remove(&id);
                self.pids_seen.remove(&id);
                out.push(AcpEvent::Core(CoreEvent::ToolUpdate {
                    chat_id: chat.to_string(),
                    tool_call_id: id.clone(),
                    status,
                    live_chunk: None,
                    result: Some(ToolResult {
                        text,
                        exit_code: None,
                        lines_added: None,
                        lines_removed: None,
                        truncated,
                    }),
                    locations: (!locations.is_empty()).then(|| {
                        locations
                            .iter()
                            .map(|path| Location {
                                path: path.clone(),
                                line: None,
                            })
                            .collect()
                    }),
                    subagent_session_id: subagent,
                    pid: None,
                }));
                let tool = self
                    .tools
                    .get(&(owner.to_string(), id.clone()))
                    .or_else(|| self.tools.get(&(session.to_string(), id.clone())))
                    .cloned();
                out.push(AcpEvent::ToolFinished {
                    chat_id: chat.to_string(),
                    tool_call_id: id.clone(),
                    tool,
                    failed: status == ToolStatus::Failed,
                    locations,
                });
            }
            other => {
                let mut event = empty(other);
                if let CoreEvent::ToolUpdate {
                    subagent_session_id,
                    ..
                } = &mut event
                {
                    *subagent_session_id = subagent;
                }
                out.push(AcpEvent::Core(event));
            }
        }
    }

    /// The `session/prompt` response closed the turn.
    pub fn on_turn_end(&mut self, session_id: &str, stop_reason: StopReason) -> Vec<AcpEvent> {
        let mut out = Vec::new();
        let Some(chat) = self.chat_of(session_id) else {
            return out;
        };
        self.flush(session_id, &chat, &mut out);
        let descendants = self.descendants_of(session_id);
        let mut to_close = descendants.clone();
        to_close.push(session_id.to_string());
        let close_status = if stop_reason == StopReason::EndTurn {
            ToolStatus::Completed
        } else {
            ToolStatus::Failed
        };
        self.close_synthesized(&to_close, &chat, close_status, &mut out);
        // Prune completed descendant subagent state and any stale pending_delegates
        // so long-running chats do not grow subagent maps across turns.
        let desc_set: HashSet<String> = descendants.into_iter().collect();
        self.pending_delegates.remove(session_id);
        let mut call_ids: HashSet<String> = HashSet::new();
        for (sess, call_id) in self.tools.keys() {
            if desc_set.contains(sess) {
                call_ids.insert(call_id.clone());
            }
        }
        for sub in &desc_set {
            self.subagent_parents.remove(sub);
            self.delegate_of_subagent.remove(sub);
            self.pending_delegates.remove(sub);
            self.synthesized.remove(sub);
            self.messages.remove(sub);
            self.thoughts.remove(sub);
            self.replaying.remove(sub);
            self.cwds.remove(sub);
        }
        self.tools.retain(|(s, _), _| !desc_set.contains(s));
        for call_id in &call_ids {
            self.live_bytes.remove(call_id);
            self.pids_seen.remove(call_id);
        }
        out.push(AcpEvent::Core(CoreEvent::TurnEnded {
            chat_id: chat,
            stop_reason,
        }));
        out
    }
}

/// ACP `stopReason` to the app's stop reason.
pub fn stop_reason(text: &str) -> StopReason {
    match text {
        "max_tokens" => StopReason::MaxTokens,
        "max_turn_requests" => StopReason::MaxTurnRequests,
        "refusal" => StopReason::Refusal,
        "cancelled" => StopReason::Cancelled,
        _ => StopReason::EndTurn,
    }
}

fn truncate(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn result_text(content: Option<&Value>) -> String {
    let Some(items) = content.and_then(Value::as_array) else {
        return String::new();
    };
    items
        .iter()
        .filter_map(|item| match item.get("type").and_then(Value::as_str) {
            Some("content") => item.get("content").and_then(text_of).map(str::to_string),
            Some("diff") => item
                .get("path")
                .and_then(Value::as_str)
                .map(|p| format!("diff {p}")),
            Some("terminal") => None,
            _ => text_of(item).map(str::to_string),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
#[path = "mapping_tests.rs"]
mod tests;
