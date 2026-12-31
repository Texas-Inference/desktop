//! Scripted event feed (delivery step 2).
//!
//! A timeline is a JSON file with the projects and chats the UI starts with,
//! the project files the right panel shows, and an ordered list of steps.
//! Each step waits `delayMs`, then does one of three things:
//!
//! - `event`: emits a [`CoreEvent`].
//! - `userPrompt`: the user sends a prompt. The UI shows it itself (the real
//!   app adds the user message when it calls `send_prompt`), so the replay
//!   emits nothing for it.
//! - `gate`: the run waits for an answer to the named approval. The replay
//!   emits the `approval_resolved` event for the configured answer.
//!
//! The shared timeline lives at `ui/src/fixtures/ship-run.json`, so the
//! browser demo and this crate replay exactly the same events.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use ti_core::events::{
    ApprovalOptionKind, ChatMeta, CoreEvent, DecidedBy, Decision, ProjectMeta, ToolCategory,
};

/// The shared fixture timeline, relative to the workspace root.
pub const SHIP_RUN: &str = "ui/src/fixtures/ship-run.json";

/// Several chats waiting at once, for the Waiting for you view.
pub const WAITING: &str = "ui/src/fixtures/waiting.json";

/// A team of parallel and nested subagents, for the Agents tab v2 and the Graph view.
pub const TEAM: &str = "ui/src/fixtures/team.json";

/// Absolute path of a fixture given relative to the workspace root.
pub fn fixture_path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(relative)
}

/// Absolute path of the shared fixture timeline.
pub fn ship_run_path() -> PathBuf {
    fixture_path(SHIP_RUN)
}

/// A whole fixture timeline.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Timeline {
    /// Short description for people reading the file.
    #[serde(default)]
    pub description: String,
    pub projects: Vec<ProjectMeta>,
    pub chats: Vec<ChatMeta>,
    /// The chat the UI opens first.
    pub active_chat_id: String,
    /// Project id to the files present before the run (project-relative).
    #[serde(default)]
    pub trees: BTreeMap<String, Vec<String>>,
    /// Project id to path to file content at the end of the run.
    #[serde(default)]
    pub files: BTreeMap<String, BTreeMap<String, String>>,
    /// Project id to path to content before the agent's first write.
    #[serde(default)]
    pub snapshots: BTreeMap<String, BTreeMap<String, String>>,
    pub steps: Vec<Step>,
}

/// One step of a timeline.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Step {
    #[serde(default)]
    pub delay_ms: u64,
    /// Marks a point the UI can fast-forward to (`?until=<label>`).
    #[serde(default)]
    pub label: Option<String>,
    /// Kept as raw JSON so tests can check it round-trips exactly.
    #[serde(default)]
    pub event: Option<serde_json::Value>,
    #[serde(default)]
    pub user_prompt: Option<UserPrompt>,
    /// Approval id the run waits on.
    #[serde(default)]
    pub gate: Option<String>,
}

/// A prompt the user sends during the replay.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UserPrompt {
    pub chat_id: String,
    pub text: String,
}

/// Errors from loading or checking a timeline.
#[derive(Debug)]
pub enum TimelineError {
    Io(std::io::Error),
    Json(serde_json::Error),
    /// A step at this index is not valid.
    Step(usize, String),
}

impl std::fmt::Display for TimelineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "cannot read timeline: {e}"),
            Self::Json(e) => write!(f, "timeline is not valid JSON: {e}"),
            Self::Step(i, msg) => write!(f, "step {i}: {msg}"),
        }
    }
}

impl std::error::Error for TimelineError {}

impl From<std::io::Error> for TimelineError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<serde_json::Error> for TimelineError {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

/// Reads and checks a timeline.
pub fn load(path: &Path) -> Result<Timeline, TimelineError> {
    let text = std::fs::read_to_string(path)?;
    let timeline: Timeline = serde_json::from_str(&text)?;
    check(&timeline)?;
    Ok(timeline)
}

/// Parses one step's event and checks it round-trips to the same JSON, so a
/// field the Rust type does not know (or names differently) is an error.
pub fn parse_event(index: usize, raw: &serde_json::Value) -> Result<CoreEvent, TimelineError> {
    let event: CoreEvent = serde_json::from_value(raw.clone())
        .map_err(|e| TimelineError::Step(index, format!("not a CoreEvent: {e}")))?;
    let back = serde_json::to_value(&event).map_err(TimelineError::Json)?;
    if &back != raw {
        return Err(TimelineError::Step(
            index,
            format!("event does not round-trip.\n fixture: {raw}\n rust:    {back}"),
        ));
    }
    Ok(event)
}

/// Checks that a timeline is consistent: each step does exactly one thing,
/// every event is a `CoreEvent` that round-trips, tool updates and subagent
/// children name known calls, gates name earlier approval requests, and chat
/// ids are known.
pub fn check(timeline: &Timeline) -> Result<(), TimelineError> {
    let chats: HashSet<&str> = timeline.chats.iter().map(|c| c.id.as_str()).collect();
    let projects: HashSet<&str> = timeline.projects.iter().map(|p| p.id.as_str()).collect();
    if !chats.contains(timeline.active_chat_id.as_str()) {
        return Err(TimelineError::Step(0, "activeChatId is not a chat".into()));
    }
    for chat in &timeline.chats {
        if !projects.contains(chat.project_id.as_str()) {
            return Err(TimelineError::Step(
                0,
                format!("chat {} has unknown project", chat.id),
            ));
        }
    }
    let mut calls: HashMap<String, ToolCategory> = HashMap::new();
    let mut approvals: HashSet<String> = HashSet::new();
    let mut labels: HashSet<String> = HashSet::new();
    let known_chat = |i: usize, id: &str| {
        if chats.contains(id) {
            Ok(())
        } else {
            Err(TimelineError::Step(i, format!("unknown chat {id}")))
        }
    };
    for (i, step) in timeline.steps.iter().enumerate() {
        let actions = [
            step.event.is_some(),
            step.user_prompt.is_some(),
            step.gate.is_some(),
        ];
        if actions.iter().filter(|a| **a).count() != 1 {
            return Err(TimelineError::Step(
                i,
                "needs exactly one of event, userPrompt, gate".into(),
            ));
        }
        if let Some(label) = &step.label
            && !labels.insert(label.clone())
        {
            return Err(TimelineError::Step(i, format!("duplicate label {label}")));
        }
        if let Some(prompt) = &step.user_prompt {
            known_chat(i, &prompt.chat_id)?;
        }
        if let Some(gate) = &step.gate
            && !approvals.contains(gate)
        {
            return Err(TimelineError::Step(
                i,
                format!("gate {gate} has no earlier approval"),
            ));
        }
        let Some(raw) = &step.event else { continue };
        match parse_event(i, raw)? {
            CoreEvent::ToolCall { chat_id, call } => {
                known_chat(i, &chat_id)?;
                if let Some(parent) = &call.parent_id
                    && calls.get(parent) != Some(&ToolCategory::Subagent)
                {
                    return Err(TimelineError::Step(
                        i,
                        format!("parent {parent} is not a delegate call"),
                    ));
                }
                if calls.insert(call.id.clone(), call.category).is_some() {
                    return Err(TimelineError::Step(
                        i,
                        format!("duplicate call {}", call.id),
                    ));
                }
            }
            CoreEvent::ToolUpdate {
                chat_id,
                tool_call_id,
                ..
            } => {
                known_chat(i, &chat_id)?;
                if !calls.contains_key(&tool_call_id) {
                    return Err(TimelineError::Step(
                        i,
                        format!("update for unknown call {tool_call_id}"),
                    ));
                }
            }
            CoreEvent::ApprovalRequested { chat_id, approval } => {
                known_chat(i, &chat_id)?;
                if !calls.contains_key(&approval.tool_call_id) {
                    return Err(TimelineError::Step(
                        i,
                        format!("approval for unknown call {}", approval.tool_call_id),
                    ));
                }
                approvals.insert(approval.id);
            }
            CoreEvent::EgressRequest {
                chat_id,
                tool_call_id: Some(call),
                ..
            } => {
                known_chat(i, &chat_id)?;
                if calls.get(&call) != Some(&ToolCategory::Command) {
                    return Err(TimelineError::Step(
                        i,
                        format!("egress request names {call}, which is not a shell call"),
                    ));
                }
            }
            CoreEvent::EscalationRequested {
                chat_id,
                escalation,
            } => {
                known_chat(i, &chat_id)?;
                if let Some(call) = &escalation.tool_call_id
                    && !calls.contains_key(call)
                {
                    return Err(TimelineError::Step(
                        i,
                        format!("escalation for unknown call {call}"),
                    ));
                }
                if escalation.options.is_empty() {
                    return Err(TimelineError::Step(i, "escalation has no options".into()));
                }
            }
            CoreEvent::FilesChanged { project_id, .. }
                if !projects.contains(project_id.as_str()) =>
            {
                return Err(TimelineError::Step(
                    i,
                    format!("unknown project {project_id}"),
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

/// How the replay answers gates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// The approval's allow-once option.
    Allow,
    Deny,
}

/// Replay settings.
#[derive(Debug, Clone, Copy)]
pub struct ReplayOptions {
    /// Delay multiplier divisor: 2.0 plays twice as fast. 0 or less plays
    /// with no delays at all.
    pub speed: f64,
    pub answer: Answer,
}

impl Default for ReplayOptions {
    fn default() -> Self {
        Self {
            speed: 0.0,
            answer: Answer::Allow,
        }
    }
}

/// Writes the timeline's events to `out` as NDJSON, one `CoreEvent` per
/// line, sleeping between steps and answering each gate. Returns the number
/// of events written.
pub fn replay(
    timeline: &Timeline,
    options: ReplayOptions,
    out: &mut impl Write,
) -> Result<usize, TimelineError> {
    let mut pending: HashMap<String, (String, Decision)> = HashMap::new();
    let mut written = 0;
    for (i, step) in timeline.steps.iter().enumerate() {
        if options.speed > 0.0 && step.delay_ms > 0 {
            let ms = step.delay_ms as f64 / options.speed;
            std::thread::sleep(Duration::from_secs_f64(ms / 1000.0));
        }
        let event = if let Some(raw) = &step.event {
            let event = parse_event(i, raw)?;
            if let CoreEvent::ApprovalRequested { chat_id, approval } = &event {
                let allow = approval
                    .options
                    .iter()
                    .any(|o| o.kind == ApprovalOptionKind::AllowOnce);
                let decision = match options.answer {
                    Answer::Allow if allow => Decision::AllowOnce,
                    _ => Decision::Deny,
                };
                pending.insert(approval.id.clone(), (chat_id.clone(), decision));
            }
            event
        } else if let Some(gate) = &step.gate {
            let (chat_id, decision) = pending
                .remove(gate)
                .ok_or_else(|| TimelineError::Step(i, format!("gate {gate} is not pending")))?;
            CoreEvent::ApprovalResolved {
                chat_id,
                approval_id: gate.clone(),
                decision,
                by: DecidedBy::User,
                auto_mode: None,
            }
        } else {
            continue;
        };
        serde_json::to_writer(&mut *out, &event)?;
        out.write_all(b"\n")?;
        out.flush()?;
        written += 1;
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ti_core::events::ApprovalKind;

    fn ship_run() -> Timeline {
        load(&ship_run_path()).unwrap_or_else(|e| panic!("{e}"))
    }

    fn events(out: &[u8]) -> Vec<CoreEvent> {
        String::from_utf8(out.to_vec())
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).expect("each line is a CoreEvent"))
            .collect()
    }

    #[test]
    fn shared_fixture_loads_and_passes_checks() {
        let t = ship_run();
        assert!(
            t.steps.len() > 40,
            "the ship run has a real number of steps"
        );
        for label in ["approval-gate", "build-running", "end", "compacted"] {
            assert!(
                t.steps.iter().any(|s| s.label.as_deref() == Some(label)),
                "label {label} missing"
            );
        }
    }

    #[test]
    fn fixture_covers_every_card_category_the_ui_draws() {
        let t = ship_run();
        let mut seen = HashSet::new();
        for (i, step) in t.steps.iter().enumerate() {
            if let Some(raw) = &step.event
                && let CoreEvent::ToolCall { call, .. } = parse_event(i, raw).unwrap()
            {
                seen.insert(call.category);
            }
        }
        for c in [
            ToolCategory::Skill,
            ToolCategory::File,
            ToolCategory::Read,
            ToolCategory::Command,
            ToolCategory::Subagent,
            ToolCategory::Tasks,
        ] {
            assert!(seen.contains(&c), "{c:?} missing");
        }
    }

    #[test]
    fn replay_answers_every_gate_and_ends_the_turn() {
        let t = ship_run();
        let mut out = Vec::new();
        let n = replay(&t, ReplayOptions::default(), &mut out).unwrap();
        let evs = events(&out);
        assert_eq!(evs.len(), n);
        let gates = t.steps.iter().filter(|s| s.gate.is_some()).count();
        let resolved_by_user = evs
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    CoreEvent::ApprovalResolved {
                        by: DecidedBy::User,
                        decision: Decision::AllowOnce,
                        ..
                    }
                )
            })
            .count();
        assert!(gates >= 2);
        assert_eq!(resolved_by_user, gates);
        assert!(evs.iter().any(|e| matches!(e, CoreEvent::TurnEnded { .. })));
        let compacted = evs
            .iter()
            .position(|e| matches!(e, CoreEvent::ContextCompacted { after: 18_200, .. }))
            .expect("the run ends with a compact");
        assert!(matches!(
            evs.get(compacted + 1),
            Some(CoreEvent::Usage { used: 18_200, .. })
        ));
    }

    #[test]
    fn waiting_fixture_has_every_kind_of_wait() {
        let t = load(&fixture_path(WAITING)).unwrap_or_else(|e| panic!("{e}"));
        let mut out = Vec::new();
        replay(&t, ReplayOptions::default(), &mut out).unwrap();
        let evs = events(&out);
        let sub_sub_approval = evs.iter().any(|e| {
            matches!(e, CoreEvent::ApprovalRequested { approval, .. } if approval.session_id == "sess_b_sub2")
        });
        assert!(sub_sub_approval, "a sub-subagent approval is waiting");
        let approvals = evs
            .iter()
            .filter(|e| matches!(e, CoreEvent::ApprovalRequested { .. }))
            .count();
        assert_eq!(approvals, 2);
        assert!(
            evs.iter()
                .any(|e| matches!(e, CoreEvent::EgressRequest { .. }))
        );
        assert!(
            evs.iter()
                .any(|e| matches!(e, CoreEvent::SpendPause { .. }))
        );
        let chats: HashSet<&str> = t.chats.iter().map(|c| c.project_id.as_str()).collect();
        assert_eq!((t.chats.len(), chats.len()), (3, 2));
    }

    #[test]
    fn team_fixture_has_parallel_and_nested_subagents() {
        let t = load(&fixture_path(TEAM)).unwrap_or_else(|e| panic!("{e}"));
        let mut out = Vec::new();
        replay(&t, ReplayOptions::default(), &mut out).unwrap();
        let evs = events(&out);
        let mut delegates_by_parent: HashMap<Option<String>, usize> = HashMap::new();
        for e in &evs {
            if let CoreEvent::ToolCall { call, .. } = e
                && call.category == ToolCategory::Subagent
            {
                *delegates_by_parent
                    .entry(call.parent_id.clone())
                    .or_default() += 1;
            }
        }
        assert_eq!(
            delegates_by_parent.get(&None),
            Some(&3),
            "three subagents start from the main agent"
        );
        assert_eq!(
            delegates_by_parent.get(&Some("d_ui".to_string())),
            Some(&1),
            "one sub-subagent starts from the dashboard subagent"
        );
        let waiting = evs.iter().any(|e| {
            matches!(e, CoreEvent::ApprovalRequested { approval, .. } if approval.session_id == "sess_contrast")
        });
        assert!(waiting, "the sub-subagent waits for approval");
        for label in ["team-running", "team-escalated", "team-waiting", "end"] {
            assert!(
                t.steps.iter().any(|s| s.label.as_deref() == Some(label)),
                "label {label} missing"
            );
        }
    }

    #[test]
    fn team_fixture_runs_in_auto_mode_and_asks_only_for_the_host_and_the_budget() {
        let t = load(&fixture_path(TEAM)).unwrap_or_else(|e| panic!("{e}"));
        let chat = t.chats.iter().find(|c| c.id == t.active_chat_id).unwrap();
        assert_eq!(chat.auto_mode, Some(true), "the team run is in auto mode");
        assert!(
            t.steps.iter().all(|s| s.gate.is_none()),
            "no approval card stops an auto mode run"
        );
        let mut out = Vec::new();
        replay(&t, ReplayOptions::default(), &mut out).unwrap();
        let evs = events(&out);
        let mut auto_ids = HashSet::new();
        for e in &evs {
            if let CoreEvent::ApprovalResolved {
                approval_id,
                by,
                auto_mode,
                ..
            } = e
            {
                assert_eq!(
                    *by,
                    DecidedBy::Policy,
                    "{approval_id} was answered by policy"
                );
                if *auto_mode == Some(true) {
                    auto_ids.insert(approval_id.clone());
                }
            }
        }
        for e in &evs {
            if let CoreEvent::ApprovalRequested { approval, .. } = e
                && approval.kind == ApprovalKind::Shell
            {
                assert!(
                    auto_ids.contains(&approval.id),
                    "{} ran under auto mode",
                    approval.id
                );
                assert!(
                    approval.preview.working_dir.is_some(),
                    "{} names its working folder",
                    approval.id
                );
            }
        }
        let egress: Vec<_> = evs
            .iter()
            .filter_map(|e| match e {
                CoreEvent::EgressRequest { tool_call_id, .. } => Some(tool_call_id.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            egress,
            vec![Some("k_shell".to_string())],
            "one new host asks"
        );
        let escalations = evs
            .iter()
            .filter(|e| matches!(e, CoreEvent::EscalationRequested { .. }))
            .count();
        assert_eq!(escalations, 1, "the budget decision escalates");
    }

    #[test]
    fn desk_fixture_reports_round_trip_as_rust_reports() {
        let text = std::fs::read_to_string(fixture_path("ui/src/fixtures/desk.json")).unwrap();
        let raw: serde_json::Value = serde_json::from_str(&text).unwrap();
        let list = raw["reports"].as_array().expect("reports array");
        assert!(list.len() >= 7, "daily, weekly, and an update");
        for item in list {
            let report: ti_core::events::Report = serde_json::from_value(item.clone())
                .unwrap_or_else(|e| panic!("{}: {e}", item["id"]));
            assert_eq!(
                &serde_json::to_value(&report).unwrap(),
                item,
                "{} round trip",
                report.id
            );
        }
        let week = list
            .iter()
            .find(|r| r["id"] == "rep_week_all_1123")
            .unwrap();
        assert!(!week["roles"].as_array().unwrap().is_empty(), "role stats");
        assert!(!week["lessons"].as_array().unwrap().is_empty(), "lessons");
    }

    #[test]
    fn replay_with_deny_resolves_gates_as_deny() {
        let t = ship_run();
        let mut out = Vec::new();
        let options = ReplayOptions {
            answer: Answer::Deny,
            ..ReplayOptions::default()
        };
        replay(&t, options, &mut out).unwrap();
        let denied = events(&out)
            .into_iter()
            .filter(|e| {
                matches!(
                    e,
                    CoreEvent::ApprovalResolved {
                        decision: Decision::Deny,
                        by: DecidedBy::User,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(denied, t.steps.iter().filter(|s| s.gate.is_some()).count());
    }

    fn tiny(steps: serde_json::Value) -> Result<(), TimelineError> {
        let json = serde_json::json!({
            "projects": [{ "id": "p", "name": "P", "root": "/p", "missing": false }],
            "chats": [{
                "id": "c", "projectId": "p", "title": "T", "created": "2026-11-28T10:00:00Z",
                "updated": "2026-11-28T10:00:00Z", "running": false, "pendingApprovals": 0,
                "imported": false
            }],
            "activeChatId": "c",
            "steps": steps
        });
        check(&serde_json::from_value(json).map_err(TimelineError::Json)?)
    }

    #[test]
    fn check_rejects_an_event_with_an_unknown_field() {
        let err = tiny(serde_json::json!([
            { "event": { "type": "turn_started", "chatId": "c", "extra": 1 } }
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("round-trip"), "{err}");
    }

    #[test]
    fn check_rejects_a_misnamed_field() {
        let err = tiny(serde_json::json!([
            { "event": { "type": "turn_started", "chat_id": "c" } }
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("not a CoreEvent"), "{err}");
    }

    #[test]
    fn check_rejects_an_update_for_an_unknown_call() {
        let err = tiny(serde_json::json!([
            { "event": { "type": "tool_update", "chatId": "c", "toolCallId": "x", "status": "completed" } }
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("unknown call"), "{err}");
    }

    #[test]
    fn check_rejects_a_gate_without_an_approval() {
        let err = tiny(serde_json::json!([{ "gate": "a1" }])).unwrap_err();
        assert!(err.to_string().contains("no earlier approval"), "{err}");
    }

    #[test]
    fn check_rejects_a_step_with_two_actions() {
        let err = tiny(serde_json::json!([
            { "gate": "a1", "userPrompt": { "chatId": "c", "text": "hi" } }
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("exactly one"), "{err}");
    }
}
