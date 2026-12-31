//! Stored events (spec 9.3) from and to `CoreEvent`s. The store keeps the
//! event JSON without its `type` and `chatId`, under the stored kind. Replay
//! turns the lines back into the events the UI renders live, so a restored
//! chat looks the same as a live one.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use ts_rs::TS;

use crate::events::{CoreEvent, DecidedBy, Decision};
use crate::store::chats::{Loaded, StoredEvent};

/// One entry of a restored chat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[ts(export, export_to = "../../../ui/src/core/types.gen.ts")]
#[allow(clippy::large_enum_variant)]
pub enum HistoryEntry {
    /// An event, replayed through the same dispatch as live events.
    Event { event: CoreEvent },
    /// A message the user sent (the UI shows these itself when live).
    User {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        source: Option<String>,
    },
}

/// `load_chat`: a chat's stored history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../ui/src/core/types.gen.ts")]
pub struct ChatHistory {
    pub chat_id: String,
    pub entries: Vec<HistoryEntry>,
    /// Lines that could not be read ("N lines of history could not be read").
    pub unreadable: u32,
}

/// The stored kind of a live event, `None` for events that are not stored
/// (deltas, live output, turn starts, tree changes, terminals).
pub fn stored_kind(event: &CoreEvent) -> Option<&'static str> {
    Some(match event {
        CoreEvent::ToolCall { .. } => "tool_call",
        CoreEvent::ToolUpdate {
            status: crate::events::ToolStatus::Completed | crate::events::ToolStatus::Failed,
            ..
        } => "tool_result",
        CoreEvent::ToolUpdate { .. } => return None,
        CoreEvent::ApprovalRequested { .. } => "approval_requested",
        CoreEvent::ApprovalResolved { .. } => "approval_resolved",
        CoreEvent::TasksUpdated { .. } => "tasks",
        CoreEvent::AssistantMessage { .. } => "assistant_message",
        CoreEvent::TurnEnded { .. } => "turn_end",
        CoreEvent::Error {
            chat_id: Some(_), ..
        } => "error",
        CoreEvent::EscalationRequested { .. } => "escalation_requested",
        CoreEvent::EscalationResolved { .. } => "escalation_resolved",
        CoreEvent::Usage { .. } => "usage",
        CoreEvent::ContextCompacted { .. } => "context_compacted",
        _ => return None,
    })
}

/// The live event type of a stored kind.
fn live_type(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "tool_call" => "tool_call",
        "tool_result" => "tool_update",
        "approval_requested" => "approval_requested",
        "approval_resolved" => "approval_resolved",
        "tasks" => "tasks_updated",
        "assistant_message" => "assistant_message",
        "turn_end" => "turn_ended",
        "error" => "error",
        "escalation_requested" => "escalation_requested",
        "escalation_resolved" => "escalation_resolved",
        "usage" => "usage",
        "context_compacted" => "context_compacted",
        _ => return None,
    })
}

/// The body of a stored line for a live event.
pub fn body_of(event: &CoreEvent) -> Map<String, Value> {
    let Ok(Value::Object(mut map)) = serde_json::to_value(event) else {
        return Map::new();
    };
    map.remove("type");
    map.remove("chatId");
    map
}

/// A body with plain fields.
pub fn body(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

/// Turns a stored line back into a live event.
pub fn to_event(stored: &StoredEvent) -> Option<CoreEvent> {
    if stored.kind == "thought" {
        return Some(CoreEvent::ThoughtDelta {
            chat_id: stored.chat_id.clone(),
            message_id: format!("thought-{}-{}", stored.device, stored.seq),
            text: stored.body.get("text")?.as_str()?.to_string(),
        });
    }
    let live = live_type(&stored.kind)?;
    let mut map = stored.body.clone();
    map.insert("type".into(), json!(live));
    map.insert("chatId".into(), json!(stored.chat_id));
    serde_json::from_value(Value::Object(map)).ok()
}

/// The UI history of a chat. Approvals still pending in the file that are not
/// currently live in the broker belonged to an earlier run, so they replay as
/// cancelled. Live pending approvals survive replay untouched.
pub fn replay(
    chat_id: &str,
    loaded: &Loaded,
    device: &str,
    live_pending: &HashSet<String>,
) -> ChatHistory {
    let mut entries = Vec::new();
    let mut open_approvals: Vec<String> = Vec::new();
    for stored in &loaded.events {
        if stored.kind == "user_message" {
            if let Some(text) = stored.body.get("text").and_then(Value::as_str) {
                if stored.device == device || ti_break!("history-other-device-as-user") {
                    entries.push(HistoryEntry::User {
                        text: text.to_string(),
                        source: stored
                            .body
                            .get("source")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                    });
                } else {
                    // Another device's message never shows as this user's
                    // own (audit B2).
                    entries.push(HistoryEntry::User {
                        text: format!("From device {}: {text}", stored.device),
                        source: Some(format!("device:{}", stored.device)),
                    });
                }
            }
            continue;
        }
        let Some(event) = to_event(stored) else {
            continue;
        };
        match &event {
            CoreEvent::ApprovalRequested { approval, .. } => {
                open_approvals.push(approval.id.clone())
            }
            CoreEvent::ApprovalResolved { approval_id, .. } => {
                open_approvals.retain(|id| id != approval_id)
            }
            _ => {}
        }
        entries.push(HistoryEntry::Event { event });
    }
    for approval_id in open_approvals {
        if live_pending.contains(&approval_id) {
            continue;
        }
        entries.push(HistoryEntry::Event {
            event: CoreEvent::ApprovalResolved {
                chat_id: chat_id.to_string(),
                approval_id,
                decision: Decision::Cancelled,
                by: DecidedBy::Policy,
                auto_mode: None,
            },
        });
    }
    ChatHistory {
        chat_id: chat_id.to_string(),
        entries,
        unreadable: loaded.unreadable,
    }
}

/// Restore (spec 15 step 7): a turn the file shows as started (a user
/// message) with no end after it, in a chat that is not running now, was
/// cut off when the app quit or crashed. It replays as interrupted, so the
/// chat shows the interrupted banner instead of a spinner that never ends.
pub fn mark_open_turn(history: &mut ChatHistory, running: bool) {
    if running || ti_break!("history-no-interrupted-mark") {
        return;
    }
    let last_user = history
        .entries
        .iter()
        .rposition(|e| matches!(e, HistoryEntry::User { .. }));
    let Some(start) = last_user else {
        return;
    };
    let ended = history.entries[start..].iter().any(|e| {
        matches!(
            e,
            HistoryEntry::Event {
                event: CoreEvent::TurnEnded { .. }
            }
        )
    });
    if !ended {
        history.entries.push(HistoryEntry::Event {
            event: CoreEvent::TurnEnded {
                chat_id: history.chat_id.clone(),
                stop_reason: crate::events::StopReason::Interrupted,
            },
        });
    }
}

/// The founder's roster (spec 9.4). A name outside it shows as "Subagent".
pub const ROSTER: [&str; 14] = [
    "Build Engineer",
    "Engineering Bar",
    "Adversarial Auditor",
    "Spec Writer",
    "Eval Builder",
    "Chief of Staff",
    "Gate Brief",
    "Writing Checker",
    "Competitor Analyst",
    "Product Teardown",
    "Node Economist",
    "Compliance Reviewer",
    "Developer Relations",
    "Marketing Lead",
];

/// The role of a subagent from its delegate instructions: the first
/// non-empty line, when it is `Role: <name>` with a roster name (the same
/// rule as `ui/src/lib/roles.ts`: `role` and the name in any case, trailing
/// dots and blanks dropped).
pub fn role_of(instructions: &str) -> &'static str {
    let Some(first) = instructions.lines().find(|l| !l.trim().is_empty()) else {
        return "Subagent";
    };
    let first = first.trim();
    let Some((label, name)) = first.split_once(':') else {
        return "Subagent";
    };
    if !label.trim().eq_ignore_ascii_case("role") {
        return "Subagent";
    }
    let name = name.trim().trim_end_matches(['.', ' ', '\t']);
    ROSTER
        .iter()
        .find(|r| r.eq_ignore_ascii_case(name))
        .copied()
        .unwrap_or("Subagent")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{StopReason, ToolCall, ToolCategory};

    fn stored(event: &CoreEvent, seq: u64) -> StoredEvent {
        StoredEvent {
            kind: stored_kind(event).unwrap().to_string(),
            ts: format!("2026-12-04T00:00:0{seq}.000Z"),
            device: "d".into(),
            seq,
            chat_id: "c".into(),
            body: body_of(event),
        }
    }

    #[test]
    fn live_events_round_trip_through_the_store() {
        let call = CoreEvent::ToolCall {
            chat_id: "c".into(),
            call: ToolCall {
                id: "t1".into(),
                tool: "shell".into(),
                extension: "developer".into(),
                category: ToolCategory::Command,
                args: json!({"command": "ls"}),
                session_id: "s".into(),
                parent_id: None,
                working_dir: Some("/p".into()),
            },
        };
        let end = CoreEvent::TurnEnded {
            chat_id: "c".into(),
            stop_reason: StopReason::Interrupted,
        };
        assert_eq!(to_event(&stored(&call, 1)), Some(call.clone()));
        assert_eq!(to_event(&stored(&end, 2)), Some(end.clone()));
        let user = StoredEvent {
            kind: "user_message".into(),
            ts: "2026-12-04T00:00:00.000Z".into(),
            device: "d".into(),
            seq: 3,
            chat_id: "c".into(),
            body: body(&[("text", json!("hello"))]),
        };
        let mut other = user.clone();
        other.device = "laptop".into();
        other.seq = 9;
        let history = replay(
            "c",
            &Loaded {
                events: vec![user, stored(&call, 1), stored(&end, 2), other],
                unreadable: 1,
            },
            "d",
            &HashSet::new(),
        );
        assert_eq!(history.entries.len(), 4);
        assert!(
            matches!(&history.entries[3], HistoryEntry::User { text, source } if text == "From device laptop: hello" && source.as_deref() == Some("device:laptop"))
        );
        assert!(matches!(&history.entries[0], HistoryEntry::User { text, .. } if text == "hello"));
        assert_eq!(history.unreadable, 1);
        assert!(
            stored_kind(&CoreEvent::TurnStarted {
                chat_id: "c".into()
            })
            .is_none()
        );
    }

    #[test]
    fn roles_come_only_from_a_first_line_with_a_roster_name() {
        assert_eq!(
            role_of("Role: Build Engineer\nFix the bundle"),
            "Build Engineer"
        );
        assert_eq!(role_of("\n  role: build engineer.\nx"), "Build Engineer");
        assert_eq!(
            role_of("Role: adversarial auditor\nx"),
            "Adversarial Auditor"
        );
        assert_eq!(role_of("Fix it\nRole: Build Engineer"), "Subagent");
        assert_eq!(role_of("Role: Galactic Overlord\nx"), "Subagent");
        assert_eq!(role_of(""), "Subagent");
    }

    #[test]
    fn a_turn_cut_off_by_a_quit_replays_as_interrupted() {
        let user = HistoryEntry::User {
            text: "go".into(),
            source: None,
        };
        let ended = HistoryEntry::Event {
            event: CoreEvent::TurnEnded {
                chat_id: "c".into(),
                stop_reason: crate::events::StopReason::EndTurn,
            },
        };
        let mut open = ChatHistory {
            chat_id: "c".into(),
            entries: vec![user.clone(), ended.clone(), user.clone()],
            unreadable: 0,
        };
        let mut running = open.clone();
        mark_open_turn(&mut open, false);
        assert!(matches!(
            open.entries.last(),
            Some(HistoryEntry::Event {
                event: CoreEvent::TurnEnded {
                    stop_reason: crate::events::StopReason::Interrupted,
                    ..
                }
            })
        ));
        mark_open_turn(&mut running, true);
        assert_eq!(running.entries.len(), 3);
        let mut closed = ChatHistory {
            chat_id: "c".into(),
            entries: vec![user, ended],
            unreadable: 0,
        };
        mark_open_turn(&mut closed, false);
        assert_eq!(closed.entries.len(), 2);
    }

    #[test]
    fn live_pending_approvals_survive_replay_without_being_cancelled() {
        use crate::events::{Approval, ApprovalKind, ApprovalPreview, Risk};
        let make_req = |id: &str| CoreEvent::ApprovalRequested {
            chat_id: "c".into(),
            approval: Approval {
                id: id.into(),
                tool_call_id: format!("tool_{id}"),
                session_id: "s".into(),
                kind: ApprovalKind::Shell,
                risk: Risk::Normal,
                reason: "Runs a command".into(),
                summary: "ls".into(),
                tool: "shell".into(),
                extension: "developer".into(),
                args: json!({"command": "ls"}),
                preview: ApprovalPreview {
                    command: Some("ls".into()),
                    path: None,
                    content_head: None,
                    diff: None,
                    working_dir: Some("/p".into()),
                },
                written_files: vec![],
                options: vec![],
            },
        };
        let live_req = make_req("appr_live");
        let stale_req = make_req("appr_stale");
        let live_pending = HashSet::from(["appr_live".to_string()]);
        let history = replay(
            "c",
            &Loaded {
                events: vec![stored(&live_req, 1), stored(&stale_req, 2)],
                unreadable: 0,
            },
            "d",
            &live_pending,
        );
        // Only the stale approval gets a synthetic Cancelled resolution; the live one stays pending.
        let cancelled: Vec<&str> = history
            .entries
            .iter()
            .filter_map(|e| match e {
                HistoryEntry::Event {
                    event:
                        CoreEvent::ApprovalResolved {
                            approval_id,
                            decision: Decision::Cancelled,
                            ..
                        },
                } => Some(approval_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(cancelled, vec!["appr_stale"]);
    }
}
