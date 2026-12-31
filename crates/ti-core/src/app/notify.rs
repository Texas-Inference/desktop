//! OS notifications (spec 10.2): an approval, a network request, or an
//! escalation waiting, a finished turn, and a failure. The shell sends a
//! notice only while the main window is not focused. Each kind has its own
//! setting. Texts are fixed: no command, path, summary, chat text, or file
//! content ever reaches a notification.

use std::collections::HashSet;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::events::{CoreEvent, Decision, HarnessState, StopReason};

/// How long an approval must stay unanswered before it notifies. Policy
/// decisions are requested and resolved back to back, so they never do.
pub const APPROVAL_GRACE: Duration = Duration::from_millis(400);

/// The three switches in Settings, Notifications (all on by default).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../ui/src/core/types.gen.ts")]
pub struct NotificationSettings {
    #[serde(default = "on")]
    pub approvals: bool,
    #[serde(default = "on")]
    pub finished: bool,
    #[serde(default = "on")]
    pub failures: bool,
}

fn on() -> bool {
    true
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            approvals: true,
            finished: true,
            failures: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Waiting,
    Finished,
    Failed,
}

/// One OS notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub kind: NoticeKind,
    pub title: &'static str,
    pub body: &'static str,
}

const APPROVAL: Notice = Notice {
    kind: NoticeKind::Waiting,
    title: "Approval waiting",
    body: "An agent is waiting for your approval.",
};
const NETWORK: Notice = Notice {
    kind: NoticeKind::Waiting,
    title: "Network access requested",
    body: "An agent asks to reach a new host.",
};
const DECISION: Notice = Notice {
    kind: NoticeKind::Waiting,
    title: "A decision is needed",
    body: "An agent needs your decision before it can go on.",
};
const FINISHED: Notice = Notice {
    kind: NoticeKind::Finished,
    title: "Turn finished",
    body: "An agent finished its turn.",
};
const FAILED: Notice = Notice {
    kind: NoticeKind::Failed,
    title: "Something failed",
    body: "An agent stopped with an error. Open Texas Inference to see it.",
};

/// What the shell does with an event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    None,
    /// Send this notice now.
    Notify(Notice),
    /// Ask `due(id)` after `APPROVAL_GRACE`.
    CheckLater(String),
}

/// Tracks approvals so only the ones a person must answer notify.
#[derive(Debug, Default)]
pub struct Notifier {
    pending: HashSet<String>,
}

impl Notifier {
    pub fn on_event(&mut self, event: &CoreEvent, settings: NotificationSettings) -> Action {
        let gate = |notice: Notice| {
            let allowed = match notice.kind {
                NoticeKind::Waiting => settings.approvals,
                NoticeKind::Finished => settings.finished,
                NoticeKind::Failed => settings.failures,
            };
            if allowed {
                Action::Notify(notice)
            } else {
                Action::None
            }
        };
        match event {
            CoreEvent::ApprovalRequested { approval, .. } => {
                self.pending.insert(approval.id.clone());
                if settings.approvals {
                    if ti_break!("notify-policy-approvals") {
                        return Action::Notify(APPROVAL);
                    }
                    Action::CheckLater(approval.id.clone())
                } else {
                    Action::None
                }
            }
            CoreEvent::ApprovalResolved {
                approval_id,
                decision,
                ..
            } => {
                self.pending.remove(approval_id);
                let _: &Decision = decision;
                Action::None
            }
            CoreEvent::EgressRequest { .. } => gate(NETWORK),
            CoreEvent::EscalationRequested { .. } => gate(DECISION),
            CoreEvent::TurnEnded { stop_reason, .. } => match stop_reason {
                StopReason::EndTurn | StopReason::MaxTokens | StopReason::MaxTurnRequests => {
                    gate(FINISHED)
                }
                StopReason::Cancelled => Action::None,
                StopReason::Refusal | StopReason::Interrupted | StopReason::Stalled => gate(FAILED),
            },
            CoreEvent::HarnessStatus {
                state: HarnessState::Failed,
                ..
            } => gate(FAILED),
            CoreEvent::Error { code, .. }
                if matches!(
                    code.as_str(),
                    "harness_failed" | "api_key_rejected" | "history_unsaved"
                ) =>
            {
                gate(FAILED)
            }
            _ => Action::None,
        }
    }

    /// After the grace period: the notice when the approval still waits.
    pub fn due(&mut self, approval_id: &str) -> Option<Notice> {
        self.pending.contains(approval_id).then_some(APPROVAL)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{Approval, ApprovalKind, ApprovalPreview, DecidedBy, Risk};

    fn approval(id: &str) -> CoreEvent {
        CoreEvent::ApprovalRequested {
            chat_id: "c".into(),
            approval: Approval {
                id: id.into(),
                kind: ApprovalKind::Shell,
                risk: Risk::Normal,
                reason: "rm -rf /secret/path".into(),
                summary: "cat ~/.ssh/id_rsa".into(),
                preview: ApprovalPreview::default(),
                written_files: Vec::new(),
                options: Vec::new(),
                tool_call_id: String::new(),
                session_id: String::new(),
                tool: "shell".into(),
                extension: "developer".into(),
                args: serde_json::json!({ "command": "cat ~/.ssh/id_rsa" }),
            },
        }
    }

    fn resolved(id: &str) -> CoreEvent {
        CoreEvent::ApprovalResolved {
            chat_id: "c".into(),
            approval_id: id.into(),
            decision: Decision::AllowOnce,
            by: DecidedBy::Policy,
            auto_mode: None,
        }
    }

    #[test]
    fn only_approvals_a_person_must_answer_notify() {
        let mut n = Notifier::default();
        let s = NotificationSettings::default();
        // A policy decision: requested and resolved back to back.
        assert_eq!(
            n.on_event(&approval("a1"), s),
            Action::CheckLater("a1".into())
        );
        n.on_event(&resolved("a1"), s);
        assert_eq!(n.due("a1"), None);
        // An approval the user must answer.
        n.on_event(&approval("a2"), s);
        let notice = n.due("a2").expect("still waiting");
        assert_eq!(notice.kind, NoticeKind::Waiting);
    }

    #[test]
    fn texts_hold_no_command_path_or_summary() {
        let mut n = Notifier::default();
        let s = NotificationSettings::default();
        n.on_event(&approval("a"), s);
        let mut notices = vec![n.due("a").unwrap()];
        for event in [
            CoreEvent::TurnEnded {
                chat_id: "c".into(),
                stop_reason: StopReason::EndTurn,
            },
            CoreEvent::TurnEnded {
                chat_id: "c".into(),
                stop_reason: StopReason::Interrupted,
            },
        ] {
            if let Action::Notify(x) = n.on_event(&event, s) {
                notices.push(x);
            }
        }
        assert_eq!(notices.len(), 3);
        for x in notices {
            for leak in ["rm -rf", "/secret", "id_rsa", ".ssh"] {
                assert!(!x.title.contains(leak) && !x.body.contains(leak));
            }
        }
    }

    #[test]
    fn each_setting_turns_its_kind_off() {
        let mut n = Notifier::default();
        let off = NotificationSettings {
            approvals: false,
            finished: false,
            failures: false,
        };
        assert_eq!(n.on_event(&approval("a"), off), Action::None);
        let ended = CoreEvent::TurnEnded {
            chat_id: "c".into(),
            stop_reason: StopReason::EndTurn,
        };
        assert_eq!(n.on_event(&ended, off), Action::None);
        let failed = CoreEvent::HarnessStatus {
            state: HarnessState::Failed,
            detail: String::new(),
        };
        assert_eq!(n.on_event(&failed, off), Action::None);
        let s = NotificationSettings::default();
        assert!(matches!(n.on_event(&ended, s), Action::Notify(_)));
        assert!(matches!(n.on_event(&failed, s), Action::Notify(_)));
        let cancelled = CoreEvent::TurnEnded {
            chat_id: "c".into(),
            stop_reason: StopReason::Cancelled,
        };
        assert_eq!(n.on_event(&cancelled, s), Action::None);
    }
}
