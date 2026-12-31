//! Events sent from the core to the UI on the `core://event` channel.
//!
//! The TypeScript copy lives in `ui/src/core/types.gen.ts`. Regenerate it with
//! `pnpm gen:types` (it runs `cargo test -p ti-core export_bindings`). CI-03
//! fails when the checked-in file is stale.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Path of the generated TypeScript file, relative to `crates/ti-core/bindings`
/// (the default `TS_RS_EXPORT_DIR`).
macro_rules! types_gen {
    () => {
        "../../../ui/src/core/types.gen.ts"
    };
}

/// State of the agent harness process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum HarnessState {
    Starting,
    Ready,
    Restarting,
    Failed,
}

/// A registered project as the sidebar shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct ProjectMeta {
    pub id: String,
    pub name: String,
    /// Absolute path of the project folder, for display.
    pub root: String,
    /// True when the folder is not at its recorded path ("Folder not found").
    #[serde(default)]
    pub missing: bool,
    /// Auto mode for new chats in this project (spec 6.8.1). Saved in
    /// `app_data`, never in the project folder. Absent means on, the default
    /// for new installs and new projects (founder, round 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auto_mode_default: Option<bool>,
}

/// A chat as the sidebar and the chat header show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct ChatMeta {
    pub id: String,
    pub project_id: String,
    pub title: String,
    /// RFC 3339 time the chat was created.
    pub created: String,
    /// RFC 3339 time of the last event, used to sort chats newest first.
    pub updated: String,
    /// A turn is in progress.
    #[serde(default)]
    pub running: bool,
    /// Approvals waiting for the user (the amber dot).
    #[serde(default)]
    pub pending_approvals: u32,
    /// The chat was not created on this device ("Imported" badge).
    #[serde(default)]
    pub imported: bool,
    /// Auto mode for this chat (spec 6.8.1). The core always sends it. If it
    /// is ever absent, the project default applies, and that defaults to on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auto_mode: Option<bool>,
}

/// Why a turn ended (ACP `stopReason`, plus the app's own reasons).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
    /// The app quit or the harness restarted during the turn.
    Interrupted,
    /// The watchdog saw no progress for too long.
    Stalled,
}

/// Tool categories from spec section 9.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum ToolCategory {
    Skill,
    File,
    Read,
    Command,
    Subagent,
    Tasks,
    Mcp,
    Other,
}

/// One tool call as the agent announced it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct ToolCall {
    pub id: String,
    /// Tool name, for example `write` or `ti-files__make_dir`.
    pub tool: String,
    /// Extension that owns the tool, for example `developer`.
    pub extension: String,
    pub category: ToolCategory,
    /// The tool's raw input.
    #[ts(type = "unknown")]
    pub args: serde_json::Value,
    /// Goose session that made the call (a subagent has its own).
    pub session_id: String,
    /// The `delegate` tool call this call belongs to, for subagent calls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub parent_id: Option<String>,
    /// Absolute working folder of the call (`_meta.goose.workingDir`). The UI
    /// shows every command as `cd <this> && <command>` (spec 10.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub working_dir: Option<String>,
}

/// Status of a tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum ToolStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
}

/// Which stream a live output chunk came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum OutputStream {
    Stdout,
    Stderr,
}

/// A piece of live command output, ANSI already stripped by the core.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct LiveChunk {
    pub stream: OutputStream,
    pub text: String,
}

/// Final result of a tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct ToolResult {
    /// Result text, capped by the core.
    pub text: String,
    /// Exit status of a shell command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub exit_code: Option<i32>,
    /// Lines added and removed by a file write or edit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub lines_added: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub lines_removed: Option<u32>,
    /// The text was cut to the storage cap.
    #[serde(default)]
    pub truncated: bool,
}

/// A file a tool call touched (ACP `locations`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct Location {
    /// Project-relative path, or absolute for a path outside the project.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub line: Option<u32>,
}

/// What an approval asks for (spec section 6.9 prompt kinds).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum ApprovalKind {
    SensitiveWrite,
    OutsideWrite,
    Shell,
    OutsideRead,
    McpTool,
    /// Any other Ask, for example an unknown tool.
    Other,
}

/// Risk the core assigned. The UI can raise it but never lowers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum Risk {
    Normal,
    High,
}

/// What the approval card shows besides the arguments.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct ApprovalPreview {
    /// The exact shell command, never truncated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub command: Option<String>,
    /// The exact path a write or read targets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub path: Option<String>,
    /// First 40 lines of the new content of a write to a new file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub content_head: Option<String>,
    /// Unified diff against the existing file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub diff: Option<String>,
    /// Absolute working folder of a shell command, shown as the `cd` prefix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub working_dir: Option<String>,
}

/// A file the chat wrote since the last approved command that a pending
/// command names or would run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct WrittenFile {
    pub path: String,
    /// Unified diff of the chat's change.
    pub diff: String,
}

/// The effect of an approval option.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum ApprovalOptionKind {
    AllowOnce,
    AllowChat,
    AllowAlways,
    Deny,
}

/// One button on the approval card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct ApprovalOption {
    pub id: String,
    pub label: String,
    pub kind: ApprovalOptionKind,
}

/// A permission request waiting for the user or decided by policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct Approval {
    pub id: String,
    /// The tool call this approval is for.
    pub tool_call_id: String,
    /// Goose session that asked (a subagent session for subagent calls).
    pub session_id: String,
    pub kind: ApprovalKind,
    pub risk: Risk,
    /// Reason from the policy table, shown to the user.
    pub reason: String,
    /// One line naming the exact command or path.
    pub summary: String,
    /// Tool name and extension. The card shows these, never the call title.
    pub tool: String,
    pub extension: String,
    #[ts(type = "unknown")]
    pub args: serde_json::Value,
    pub preview: ApprovalPreview,
    #[serde(default)]
    pub written_files: Vec<WrittenFile>,
    pub options: Vec<ApprovalOption>,
}

/// How an approval was settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum Decision {
    AllowOnce,
    AllowChat,
    AllowAlways,
    Deny,
    /// The turn was cancelled, Stop was pressed, or the app quit.
    Cancelled,
}

/// Who settled an approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum DecidedBy {
    Policy,
    User,
}

/// State of one line in the chat's task list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum TaskState {
    Pending,
    InProgress,
    Done,
    /// A line that is not a checkbox.
    Note,
}

/// One line of the chat's task list (spec section 9.2, `todo__todo_write`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct Task {
    pub id: String,
    pub text: String,
    pub state: TaskState,
    /// Nesting depth from the markdown indentation, 0 at the top.
    #[serde(default)]
    pub depth: u32,
}

/// How a path changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
}

/// One changed path in a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct ChangedPath {
    /// Project-relative path. Folders end with `/`.
    pub path: String,
    pub kind: ChangeKind,
}

/// Who changed the files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum ChangeSource {
    Agent,
    Watcher,
}

/// A process the agent started and the core tracks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct Process {
    pub pid: u32,
    pub tool_call_id: String,
    pub command: String,
    /// RFC 3339 start time.
    pub started: String,
}

/// The agent an escalation is about: its Goose session and its role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct AgentRef {
    pub session_id: String,
    /// Role from the `Role:` line of the delegate instructions, "Lead" for the
    /// main agent, or "Subagent" when the line is missing (spec 9.4).
    pub role: String,
}

/// Why something failed: the command, its exit code and key output lines,
/// or the failing test.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct EscalationEvidence {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub command: Option<String>,
    /// Absolute working folder of the command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub working_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub exit_code: Option<i32>,
    /// Key output lines, at most 20.
    #[serde(default)]
    pub lines: Vec<String>,
    /// The failing test, when a test failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub test: Option<String>,
}

/// The effect of an escalation option.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum EscalationOptionKind {
    /// Approve the recommendation.
    Approve,
    /// Reply with another instruction (free text).
    Reply,
    /// Stop the task.
    Stop,
}

/// One button on the escalation card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct EscalationOption {
    pub id: String,
    pub label: String,
    pub kind: EscalationOptionKind,
}

/// A failure the lead could not solve within its guardrails (spec 9.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct Escalation {
    pub id: String,
    /// The `ti-files__escalate` call that raised it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tool_call_id: Option<String>,
    /// The agent whose work failed.
    pub agent: AgentRef,
    pub title: String,
    /// What failed, in one sentence.
    pub failed: String,
    /// Why: the evidence.
    pub evidence: EscalationEvidence,
    /// What was tried, one line per attempt, oldest first.
    #[serde(default)]
    pub tried: Vec<String>,
    pub recommendation: String,
    pub options: Vec<EscalationOption>,
}

/// How an escalation was answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum EscalationAnswer {
    Approve,
    Reply,
    Stop,
    /// The turn was cancelled or the chat was deleted before an answer.
    Cancelled,
}

/// The period a report covers (spec 10.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum ReportPeriod {
    Day,
    Week,
}

/// A report built from the stored events, or an update drafted from reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum ReportKind {
    Report,
    /// A draft for people outside the app, for example an investor update.
    Update,
}

/// Counts for one period, computed from the event files without the model.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct ReportStats {
    /// What shipped, one line each.
    #[serde(default)]
    pub shipped: Vec<String>,
    pub files_changed: u32,
    pub tasks_done: u32,
    /// Decisions the user made: escalation answers and denied approvals.
    #[serde(default)]
    pub decisions: Vec<String>,
    pub recovered: u32,
    pub escalations: u32,
    /// Minutes with a live turn.
    pub active_minutes: u32,
    pub tokens: u32,
    /// The same figure for each earlier period, oldest first, for the trend.
    #[serde(default)]
    pub trend: Vec<u32>,
}

/// How one role did over the period.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct RoleStat {
    pub role: String,
    pub runs: u32,
    pub succeeded: u32,
    pub recovered: u32,
    pub avg_seconds: u32,
    /// The most common failure causes, most frequent first.
    #[serde(default)]
    pub top_failures: Vec<String>,
}

/// A lesson or recurring failure pattern, with a drafted rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct Lesson {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub occurrences: u32,
    /// Where the rule would go: the global hints or a named skill.
    pub target: String,
    /// The drafted text. Nothing changes until the user approves it.
    pub rule_draft: String,
}

/// A daily or weekly report, or an update draft (spec 10.7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = types_gen!())]
pub struct Report {
    pub id: String,
    pub kind: ReportKind,
    pub period: ReportPeriod,
    /// The project, or absent for "All projects".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub project_id: Option<String>,
    pub title: String,
    /// RFC 3339 dates the report covers.
    pub start: String,
    pub end: String,
    /// RFC 3339 time it was generated.
    pub generated: String,
    /// The narrative, written by one model call from the stats.
    pub markdown: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stats: Option<ReportStats>,
    #[serde(default)]
    pub roles: Vec<RoleStat>,
    #[serde(default)]
    pub lessons: Vec<Lesson>,
}

/// Billing mode for autonomous loop quota governance (RFC-1 L1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum BillingMode {
    #[default]
    CodingPlan,
    PayPerToken,
}

/// Seven-stage verified state machine for the 24/7 Loop Engine (RFC-1 L2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum LoopStage {
    Audit,
    Ticket,
    Build,
    ChaosFuzz,
    AdversarialReAudit,
    DocsSync,
    ResearchNextBottleneck,
}

/// One event on `core://event` (spec section 7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[ts(export, export_to = types_gen!())]
pub enum CoreEvent {
    HarnessStatus {
        state: HarnessState,
        detail: String,
    },
    ChatUpdated {
        chat: ChatMeta,
    },
    TurnStarted {
        chat_id: String,
    },
    TurnEnded {
        chat_id: String,
        stop_reason: StopReason,
    },
    AssistantDelta {
        chat_id: String,
        message_id: String,
        text: String,
    },
    AssistantMessage {
        chat_id: String,
        message_id: String,
        text: String,
    },
    ThoughtDelta {
        chat_id: String,
        message_id: String,
        text: String,
    },
    ToolCall {
        chat_id: String,
        call: ToolCall,
    },
    ToolUpdate {
        chat_id: String,
        tool_call_id: String,
        status: ToolStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        live_chunk: Option<LiveChunk>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        result: Option<ToolResult>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        locations: Option<Vec<Location>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        subagent_session_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pid: Option<u32>,
    },
    ApprovalRequested {
        chat_id: String,
        approval: Approval,
    },
    ApprovalResolved {
        chat_id: String,
        approval_id: String,
        decision: Decision,
        by: DecidedBy,
        /// The policy allowed the call under auto mode (spec 6.8.1), not under
        /// the default table.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        auto_mode: Option<bool>,
    },
    TasksUpdated {
        chat_id: String,
        tasks: Vec<Task>,
    },
    Usage {
        chat_id: String,
        used: u32,
        size: u32,
    },
    /// The user compacted the chat's context (`compact_chat`, Goose `/compact`).
    ContextCompacted {
        chat_id: String,
        /// Tokens in context before and after.
        before: u32,
        after: u32,
    },
    FilesChanged {
        project_id: String,
        paths: Vec<ChangedPath>,
        source: ChangeSource,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        chat_id: Option<String>,
    },
    EgressRequest {
        request_id: String,
        /// Host in ASCII (punycode for IDNs).
        host: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        host_unicode: Option<String>,
        port: u16,
        chat_id: String,
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        group: Option<String>,
        /// The shell call whose process asked, when the core can tell.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        tool_call_id: Option<String>,
    },
    SpendPause {
        /// Model requests made in the window.
        requests: u32,
        /// Length of the window in seconds.
        window: u32,
    },
    ProcessesChanged {
        chat_id: String,
        processes: Vec<Process>,
    },
    Error {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        chat_id: Option<String>,
        code: String,
        message: String,
    },
    /// The lead asks the user to decide (spec 9.4). Shown in Waiting for you
    /// and inline in the chat.
    EscalationRequested {
        chat_id: String,
        escalation: Escalation,
    },
    /// The escalation was answered (`answer_escalation`) or cancelled.
    EscalationResolved {
        chat_id: String,
        escalation_id: String,
        answer: EscalationAnswer,
        /// The user's free-text instruction for `reply`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        text: Option<String>,
    },
    /// Output from a user terminal (spec 6.16), as UTF-8 text with ANSI kept.
    TerminalOutput {
        terminal_id: String,
        data: String,
    },
    /// A user terminal's shell exited.
    TerminalExited {
        terminal_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        code: Option<i32>,
    },
    /// A report or update draft was generated (spec 10.7).
    ReportReady {
        report: Report,
    },
    /// Live quota governor telemetry (RFC-1 L1).
    QuotaUpdated {
        billing_mode: BillingMode,
        frontier_slots_active: u32,
        frontier_slots_max: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        frontier_paused_until_ms: Option<u64>,
        local_slots_active: u32,
        local_slots_max: u32,
        daily_pct: u8,
        weekly_pct: u8,
        monthly_pct: u8,
    },
    /// A 24/7 Loop Engine item transitioned between stages (RFC-1 L2).
    LoopStageChanged {
        project_id: String,
        item_id: String,
        from: LoopStage,
        to: LoopStage,
        verdict: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        commit_sha: Option<String>,
    },
    /// A candidate rule under 7-day dogfooding probation changed status (RFC-1 L4).
    ProbationAlert {
        rule_id: String,
        status: ProbationStatus,
        reason: String,
    },
    /// A 5-minute Morning Digest was built (RFC-1 L5).
    MorningDigestReady {
        date: String,
        verified_count: u32,
        blocked_count: u32,
        drafts_count: u32,
    },
}

/// Lifecycle state of a rule under the 7-day dogfooding probation protocol (RFC-1 L4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = types_gen!())]
pub enum ProbationStatus {
    Probation,
    Eligible,
    Locked,
    Quarantined,
    Retired,
}

impl CoreEvent {
    /// An `error` event with no chat.
    pub fn error(code: &str, message: &str) -> Self {
        CoreEvent::Error {
            chat_id: None,
            code: code.to_string(),
            message: message.to_string(),
        }
    }
}

/// Where the core sends `CoreEvent`s. The Tauri crate forwards them to
/// `core://event`; tests collect them.
pub trait EventSink: Send + Sync + 'static {
    fn emit(&self, event: CoreEvent);
}

/// An `EventSink` over an unbounded channel. Emitting never blocks.
#[derive(Clone)]
pub struct ChannelSink(tokio::sync::mpsc::UnboundedSender<CoreEvent>);

impl ChannelSink {
    pub fn new() -> (Self, tokio::sync::mpsc::UnboundedReceiver<CoreEvent>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        (Self(tx), rx)
    }
}

impl EventSink for ChannelSink {
    fn emit(&self, event: CoreEvent) {
        let _ = self.0.send(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> serde_json::Value {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(path).expect("fixture readable");
        serde_json::from_str(&text).expect("fixture is JSON")
    }

    #[test]
    fn harness_status_json_matches_fixture() {
        let event = CoreEvent::HarnessStatus {
            state: HarnessState::Ready,
            detail: "agent started".into(),
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json, fixture("core_event_harness_status.json"));
        let back: CoreEvent = serde_json::from_value(json).unwrap();
        assert_eq!(back, event);
    }

    #[test]
    fn error_json_matches_fixture() {
        let event = CoreEvent::Error {
            chat_id: Some("01JDXK3ZQ8R6V2Y5T7N9M4P1BC".into()),
            code: "harness_failed".into(),
            message: "The agent stopped.".into(),
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json, fixture("core_event_error.json"));
    }

    #[test]
    fn error_without_chat_omits_chat_id() {
        let event = CoreEvent::Error {
            chat_id: None,
            code: "x".into(),
            message: "y".into(),
        };
        let json = serde_json::to_string(&event).unwrap();
        assert_eq!(json, r#"{"type":"error","code":"x","message":"y"}"#);
    }

    fn round_trip_fixture(name: &str) -> CoreEvent {
        let json = fixture(name);
        let event: CoreEvent = serde_json::from_value(json.clone()).expect("fixture parses");
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            json,
            "{name} round trip"
        );
        event
    }

    #[test]
    fn tool_call_json_matches_fixture() {
        let event = round_trip_fixture("core_event_tool_call.json");
        let CoreEvent::ToolCall { call, .. } = event else {
            panic!("not a tool_call");
        };
        assert_eq!(call.category, ToolCategory::File);
        assert_eq!(call.parent_id.as_deref(), Some("call_delegate_1"));
        assert_eq!(call.args["path"], "docs/plan.md");
    }

    #[test]
    fn tool_update_json_matches_fixture() {
        let event = round_trip_fixture("core_event_tool_update.json");
        let CoreEvent::ToolUpdate {
            status,
            live_chunk,
            locations,
            pid,
            ..
        } = event
        else {
            panic!("not a tool_update");
        };
        assert_eq!(status, ToolStatus::InProgress);
        assert_eq!(live_chunk.unwrap().stream, OutputStream::Stderr);
        assert_eq!(locations.unwrap()[0].path, "src/pages/pricing.md");
        assert_eq!(pid, Some(41207));
    }

    #[test]
    fn approval_requested_json_matches_fixture() {
        let event = round_trip_fixture("core_event_approval_requested.json");
        let CoreEvent::ApprovalRequested { approval, .. } = event else {
            panic!("not an approval_requested");
        };
        assert_eq!(approval.kind, ApprovalKind::Shell);
        assert_eq!(approval.risk, Risk::Normal);
        let kinds: Vec<_> = approval.options.iter().map(|o| o.kind).collect();
        assert_eq!(
            kinds,
            vec![
                ApprovalOptionKind::AllowOnce,
                ApprovalOptionKind::AllowChat,
                ApprovalOptionKind::Deny
            ]
        );
        assert_eq!(approval.written_files.len(), 1);
    }

    #[test]
    fn files_changed_json_matches_fixture() {
        let event = round_trip_fixture("core_event_files_changed.json");
        let CoreEvent::FilesChanged { paths, source, .. } = event else {
            panic!("not a files_changed");
        };
        assert_eq!(source, ChangeSource::Agent);
        assert_eq!(paths[1].kind, ChangeKind::Modified);
    }

    #[test]
    fn tool_update_without_extras_omits_optional_fields() {
        let event = CoreEvent::ToolUpdate {
            chat_id: "c".into(),
            tool_call_id: "t".into(),
            status: ToolStatus::Completed,
            live_chunk: None,
            result: None,
            locations: None,
            subagent_session_id: None,
            pid: None,
        };
        assert_eq!(
            serde_json::to_string(&event).unwrap(),
            r#"{"type":"tool_update","chatId":"c","toolCallId":"t","status":"completed"}"#
        );
    }

    #[test]
    fn every_variant_tag_is_snake_case() {
        let samples = [
            (
                CoreEvent::TurnEnded {
                    chat_id: "c".into(),
                    stop_reason: StopReason::MaxTurnRequests,
                },
                "turn_ended",
            ),
            (
                CoreEvent::SpendPause {
                    requests: 150,
                    window: 600,
                },
                "spend_pause",
            ),
            (
                CoreEvent::ApprovalResolved {
                    chat_id: "c".into(),
                    approval_id: "a".into(),
                    decision: Decision::AllowChat,
                    by: DecidedBy::User,
                    auto_mode: None,
                },
                "approval_resolved",
            ),
            (
                CoreEvent::EgressRequest {
                    request_id: "r".into(),
                    host: "xn--pple-43d.com".into(),
                    host_unicode: Some("аpple.com".into()),
                    port: 443,
                    chat_id: "c".into(),
                    command: "curl".into(),
                    group: None,
                    tool_call_id: None,
                },
                "egress_request",
            ),
        ];
        let compacted = CoreEvent::ContextCompacted {
            chat_id: "c".into(),
            before: 112_400,
            after: 18_200,
        };
        assert_eq!(
            serde_json::to_string(&compacted).unwrap(),
            r#"{"type":"context_compacted","chatId":"c","before":112400,"after":18200}"#
        );
        for (event, tag) in samples {
            let json = serde_json::to_value(&event).unwrap();
            assert_eq!(json["type"], tag);
        }
        let json = serde_json::to_value(CoreEvent::TurnEnded {
            chat_id: "c".into(),
            stop_reason: StopReason::MaxTurnRequests,
        })
        .unwrap();
        assert_eq!(json["stopReason"], "max_turn_requests");
    }

    #[test]
    fn egress_request_and_spend_pause_shapes() {
        let event = CoreEvent::EgressRequest {
            request_id: "r".into(),
            host: "xn--pple-43d.com".into(),
            host_unicode: Some("\u{430}pple.com".into()),
            port: 443,
            chat_id: "c".into(),
            command: "curl".into(),
            group: None,
            tool_call_id: None,
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "type": "egress_request",
                "requestId": "r",
                "host": "xn--pple-43d.com",
                "hostUnicode": "\u{430}pple.com",
                "port": 443,
                "chatId": "c",
                "command": "curl"
            })
        );
        let pause = CoreEvent::SpendPause {
            requests: 150,
            window: 600,
        };
        assert_eq!(
            serde_json::to_value(&pause).unwrap(),
            serde_json::json!({"type": "spend_pause", "requests": 150, "window": 600})
        );
    }

    #[test]
    fn escalation_requested_json_matches_fixture() {
        let event = round_trip_fixture("core_event_escalation_requested.json");
        let CoreEvent::EscalationRequested { escalation, .. } = event else {
            panic!("not an escalation_requested");
        };
        assert_eq!(escalation.agent.role, "Build Engineer");
        assert_eq!(escalation.evidence.exit_code, Some(1));
        assert_eq!(escalation.tried.len(), 1);
        let kinds: Vec<_> = escalation.options.iter().map(|o| o.kind).collect();
        assert_eq!(
            kinds,
            vec![
                EscalationOptionKind::Approve,
                EscalationOptionKind::Reply,
                EscalationOptionKind::Stop
            ]
        );
    }

    #[test]
    fn escalation_resolved_carries_the_reply_text() {
        let event = CoreEvent::EscalationResolved {
            chat_id: "c".into(),
            escalation_id: "e".into(),
            answer: EscalationAnswer::Reply,
            text: Some("Keep the library, raise the budget to 220 kB.".into()),
        };
        assert_eq!(
            serde_json::to_string(&event).unwrap(),
            r#"{"type":"escalation_resolved","chatId":"c","escalationId":"e","answer":"reply","text":"Keep the library, raise the budget to 220 kB."}"#
        );
    }

    #[test]
    fn auto_mode_fields_are_omitted_when_absent() {
        let resolved = CoreEvent::ApprovalResolved {
            chat_id: "c".into(),
            approval_id: "a".into(),
            decision: Decision::AllowOnce,
            by: DecidedBy::Policy,
            auto_mode: None,
        };
        assert!(
            !serde_json::to_string(&resolved)
                .unwrap()
                .contains("autoMode")
        );
        let auto = CoreEvent::ApprovalResolved {
            chat_id: "c".into(),
            approval_id: "a".into(),
            decision: Decision::AllowOnce,
            by: DecidedBy::Policy,
            auto_mode: Some(true),
        };
        assert_eq!(serde_json::to_value(&auto).unwrap()["autoMode"], true);
        let chat: ChatMeta = serde_json::from_str(
            r#"{"id":"c","projectId":"p","title":"t","created":"x","updated":"y","autoMode":true}"#,
        )
        .unwrap();
        assert_eq!(chat.auto_mode, Some(true));
    }

    #[test]
    fn terminal_and_report_events_serialize_camel_case() {
        let out = CoreEvent::TerminalOutput {
            terminal_id: "t1".into(),
            data: "$ ls\r\n".into(),
        };
        assert_eq!(
            serde_json::to_string(&out).unwrap(),
            r#"{"type":"terminal_output","terminalId":"t1","data":"$ ls\r\n"}"#
        );
        let report = CoreEvent::ReportReady {
            report: Report {
                id: "r".into(),
                kind: ReportKind::Report,
                period: ReportPeriod::Week,
                project_id: None,
                title: "Week".into(),
                start: "2026-11-23".into(),
                end: "2026-11-29".into(),
                generated: "2026-11-28T18:00:00Z".into(),
                markdown: "# Week".into(),
                stats: Some(ReportStats::default()),
                roles: vec![],
                lessons: vec![],
            },
        };
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["type"], "report_ready");
        assert_eq!(json["report"]["period"], "week");
        assert!(json["report"].get("projectId").is_none());
        assert_eq!(json["report"]["stats"]["filesChanged"], 0);
    }

    #[test]
    fn harness_states_serialize_snake_case() {
        let all = [
            (HarnessState::Starting, "starting"),
            (HarnessState::Ready, "ready"),
            (HarnessState::Restarting, "restarting"),
            (HarnessState::Failed, "failed"),
        ];
        for (state, name) in all {
            assert_eq!(serde_json::to_value(state).unwrap(), name);
        }
    }
}
