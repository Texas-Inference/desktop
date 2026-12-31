//! Broker: policy, consent, UI, and the `_meta.ti` answer.

use super::*;
use crate::events::ApprovalOptionKind;
use crate::paths::AppPaths;
use crate::store::integrity::Integrity;

struct Dir {
    chat: ChatContext,
}

impl ChatDirectory for Dir {
    fn chat_for_session(&self, session_id: &str) -> Option<ChatContext> {
        (session_id == "s1").then(|| self.chat.clone())
    }
    fn project_roots(&self) -> Vec<PathBuf> {
        vec![self.chat.root.path().to_path_buf()]
    }
}

struct Setup {
    _dir: tempfile::TempDir,
    broker: Arc<Broker>,
    events: tokio::sync::mpsc::UnboundedReceiver<CoreEvent>,
    root: PathBuf,
}

fn setup() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(dir.path()).unwrap();
    let proj = base.join("proj");
    std::fs::create_dir_all(proj.join("docs")).unwrap();
    let bin = base.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for p in ["ls", "git", "ls.exe", "git.exe"] {
        std::fs::write(bin.join(p), "x").unwrap();
    }
    let root = ProjectRoot::open(&proj)
        .unwrap()
        .with_case_insensitive(false)
        .with_nfc(false);
    let (sink, events) = crate::events::ChannelSink::new();
    let sink: Arc<dyn EventSink> = Arc::new(sink);
    let paths = AppPaths::new(base.join("app"), base.join("logs"));
    let consent = Arc::new(Consent::new(
        paths.clone(),
        Integrity::new(
            zeroize::Zeroizing::new(vec![1; 32]),
            None,
            base.join("integrity.json"),
        ),
    ));
    let broker = Broker::new(
        consent,
        UiApprovals::new(sink.clone()),
        Arc::new(Dir {
            chat: ChatContext {
                chat_id: "chat-1".into(),
                project_id: "proj-1".into(),
                root,
                user_servers: vec!["notes".into()],
                auto_mode: false,
                escalation_pending: false,
                read_only_auditor: false,
            },
        }),
        EgressCredentials::default(),
        sink,
        BrokerSettings {
            os: ShellOs::Unix,
            windows_commands: true,
            protected: vec![base.join("app"), base.join("logs")],
            egress_port: 4999,
            shell_search: Some(vec![bin]),
        },
    );
    broker.turn_started("chat-1");
    Setup {
        _dir: dir,
        broker: Arc::new(broker),
        events,
        root: proj,
    }
}

fn request(tool: &str, raw: Value, root: &std::path::Path) -> Value {
    json!({
        "sessionId": "s1",
        "toolCall": {
            "toolCallId": "call-1",
            "title": "title is never used",
            "rawInput": raw,
            "_meta": {"goose": {
                "toolCall": {"toolName": tool, "extensionName": "developer"},
                "sessionId": "s1",
                "workingDir": root
            }}
        },
        "options": [
            {"optionId": "allow_once", "name": "Allow", "kind": "allow_once"},
            {"optionId": "reject_once", "name": "Deny", "kind": "reject_once"}
        ]
    })
}

fn option(response: &Value) -> Option<&str> {
    response
        .pointer("/outcome/optionId")
        .and_then(Value::as_str)
}

/// The next card the user must answer (policy decisions are recorded as
/// requests too, with no options).
async fn next_approval(events: &mut tokio::sync::mpsc::UnboundedReceiver<CoreEvent>) -> Approval {
    loop {
        match events.recv().await.unwrap() {
            CoreEvent::ApprovalRequested { approval, .. } if !approval.options.is_empty() => {
                return approval;
            }
            _ => continue,
        }
    }
}

#[tokio::test]
async fn auto_allowed_write_carries_write_targets() {
    let s = setup();
    let out = s
        .broker
        .decide(
            &request(
                "write",
                json!({"path": "docs/a.md", "content": "x"}),
                &s.root,
            ),
            None,
        )
        .await;
    assert!(out.allowed);
    assert_eq!(option(&out.response), Some("allow_once"));
    assert_eq!(
        out.response.pointer("/_meta/ti/writeTargets").unwrap(),
        &json!([s.root.join("docs/a.md")])
    );
}

#[tokio::test]
async fn auto_allowed_read_only_shell_is_readonly_with_no_egress() {
    let s = setup();
    let out = s
        .broker
        .decide(
            &request("shell", json!({"command": "ls docs"}), &s.root),
            None,
        )
        .await;
    assert_eq!(option(&out.response), Some("allow_once"));
    assert_eq!(
        out.response.pointer("/_meta/ti/shellProfile").unwrap(),
        "readonly"
    );
    assert!(out.response.pointer("/_meta/ti/egressProxy").is_none());
}

#[tokio::test]
async fn ask_goes_to_the_ui_and_an_approved_shell_gets_a_credential() {
    let mut s = setup();
    let broker = s.broker.clone();
    let root = s.root.clone();
    let task = tokio::spawn(async move {
        broker
            .decide(
                &request("shell", json!({"command": "git push"}), &root),
                None,
            )
            .await
    });
    let approval = next_approval(&mut s.events).await;
    assert_eq!(approval.kind, ApprovalKind::Shell);
    assert_eq!(approval.summary, "git push");
    assert_eq!(approval.tool, "shell");
    let ids: Vec<_> = approval.options.iter().map(|o| o.id.as_str()).collect();
    assert_eq!(ids, ["allow_once", "allow_chat", "deny"]);
    assert!(s.broker.approvals.answer(&approval.id, "allow_chat"));
    let out = task.await.unwrap();
    assert!(out.allowed);
    assert_eq!(out.decided_by, DecidedBy::User);
    assert_eq!(
        out.response.pointer("/_meta/ti/shellProfile").unwrap(),
        "approved"
    );
    let proxy = out
        .response
        .pointer("/_meta/ti/egressProxy")
        .unwrap()
        .as_str()
        .unwrap();
    // The credential names the shell call that asked (`egress_request.toolCallId`).
    let creds = proxy
        .trim_start_matches("http://")
        .split('@')
        .next()
        .unwrap()
        .to_string();
    let (id, secret) = creds.split_once(':').unwrap();
    let verified = s
        .broker
        .credentials
        .verify(id, secret)
        .expect("live credential");
    assert_eq!(verified.scope.tool_call_id.as_deref(), Some("call-1"));
    assert!(
        proxy.starts_with("http://") && proxy.ends_with("@127.0.0.1:4999"),
        "{proxy}"
    );
    assert_eq!(s.broker.credentials.live_count(), 1);
    s.broker.command_finished("chat-1", "call-1");
    assert_eq!(s.broker.credentials.live_count(), 0);
    // The chat grant now settles the same command without a prompt, with a
    // fresh credential.
    let again = s
        .broker
        .decide(
            &request("shell", json!({"command": "git push"}), &s.root),
            None,
        )
        .await;
    assert!(again.allowed);
    assert_eq!(again.decided_by, DecidedBy::Policy);
    assert!(again.response.pointer("/_meta/ti/egressProxy").is_some());
    // A write in the chat voids it.
    s.broker
        .decide(
            &request(
                "write",
                json!({"path": "docs/b.md", "content": "x"}),
                &s.root,
            ),
            None,
        )
        .await;
    let broker = s.broker.clone();
    let root = s.root.clone();
    let task = tokio::spawn(async move {
        broker
            .decide(
                &request("shell", json!({"command": "git push"}), &root),
                None,
            )
            .await
    });
    let approval = next_approval(&mut s.events).await;
    assert!(s.broker.approvals.answer(&approval.id, "deny"));
    let out = task.await.unwrap();
    assert!(!out.allowed);
    assert_eq!(option(&out.response), Some("reject_once"));
}

#[tokio::test]
async fn stop_cancels_pending_approvals_and_revokes_credentials() {
    let mut s = setup();
    let mut tasks = Vec::new();
    for command in ["make a", "make b"] {
        let broker = s.broker.clone();
        let root = s.root.clone();
        tasks.push(tokio::spawn(async move {
            broker
                .decide(&request("shell", json!({"command": command}), &root), None)
                .await
        }));
    }
    next_approval(&mut s.events).await;
    next_approval(&mut s.events).await;
    assert_eq!(s.broker.approvals.pending_count("chat-1"), 2);
    s.broker.stop_chat("chat-1");
    for task in tasks {
        let out = task.await.unwrap();
        assert_eq!(out.response, answer::cancelled());
    }
    assert_eq!(s.broker.approvals.pending_count("chat-1"), 0);
}

#[tokio::test]
async fn deny_and_unknown_session_answer_reject_once() {
    let s = setup();
    let out = s
        .broker
        .decide(
            &request(
                "delegate",
                json!({"instructions": "x", "source": "r"}),
                &s.root,
            ),
            None,
        )
        .await;
    assert_eq!(option(&out.response), Some("reject_once"));
    let mut other = request(
        "write",
        json!({"path": "docs/a.md", "content": "x"}),
        &s.root,
    );
    other["sessionId"] = json!("unknown");
    let out = s.broker.decide(&other, None).await;
    assert_eq!(option(&out.response), Some("reject_once"));
    assert_eq!(out.chat_id, None);
}

#[tokio::test]
async fn fallback_identity_from_the_earlier_tool_call() {
    let s = setup();
    let mut req = request(
        "write",
        json!({"path": "docs/a.md", "content": "x"}),
        &s.root,
    );
    req["toolCall"]["_meta"]["goose"]
        .as_object_mut()
        .unwrap()
        .remove("toolCall");
    let out = s
        .broker
        .decide(&req, Some(("write".into(), "developer".into())))
        .await;
    assert_eq!(option(&out.response), Some("allow_once"));
}

#[test]
fn permission_input_reads_patch_0005_meta() {
    let req = json!({
        "sessionId": "root",
        "toolCall": {
            "toolCallId": "c9", "title": "t", "rawInput": {"path": "x"},
            "locations": [{"path": "/p/x"}],
            "_meta": {"goose": {"toolCall": {"toolName": "write", "extensionName": "developer"}, "sessionId": "sub", "parentSessionId": "root", "workingDir": "/p"}}
        }
    });
    let input = permission_input(&req);
    assert_eq!(input.session_id, "root");
    assert_eq!(input.asking_session.as_deref(), Some("sub"));
    assert_eq!(input.parent_session_id.as_deref(), Some("root"));
    assert_eq!(input.working_dir, Some(PathBuf::from("/p")));
    assert_eq!(input.meta_tool, Some(("write".into(), "developer".into())));
    assert_eq!(input.locations, vec!["/p/x".to_string()]);
}

#[tokio::test]
async fn no_credential_outside_a_running_turn_and_turn_end_ends_them() {
    let mut s = setup();
    s.broker
        .consent
        .record(
            "proj-1",
            "chat-1",
            &Subject::Shell {
                command: "git push".into(),
            },
            Answer::AllowChat,
        )
        .unwrap();
    let out = s
        .broker
        .decide(
            &request("shell", json!({"command": "git push"}), &s.root),
            None,
        )
        .await;
    assert!(out.allowed);
    assert_eq!(s.broker.credentials.live_count(), 1);
    s.broker.turn_ended("chat-1");
    assert_eq!(
        s.broker.credentials.live_count(),
        0,
        "credentials end with the turn"
    );
    // No turn runs now: an approved command gets no credential and is refused.
    let out = s
        .broker
        .decide(
            &request("shell", json!({"command": "git push"}), &s.root),
            None,
        )
        .await;
    assert!(!out.allowed);
    assert_eq!(option(&out.response), Some("reject_once"));
    assert_eq!(s.broker.credentials.live_count(), 0);
    // Stop while a card is open: the answer comes after the turn is gone.
    s.broker.turn_started("chat-1");
    let broker = s.broker.clone();
    let root = s.root.clone();
    let task = tokio::spawn(async move {
        broker
            .decide(&request("shell", json!({"command": "make"}), &root), None)
            .await
    });
    let approval = next_approval(&mut s.events).await;
    s.broker.turns.lock().unwrap().remove("chat-1");
    assert!(s.broker.approvals.answer(&approval.id, "allow_once"));
    let out = task.await.unwrap();
    assert!(!out.allowed);
    assert_eq!(s.broker.credentials.live_count(), 0);
    // The agent stopping revokes everything.
    s.broker.turn_started("chat-1");
    s.broker
        .decide(
            &request("shell", json!({"command": "git push"}), &s.root),
            None,
        )
        .await;
    assert_eq!(s.broker.credentials.live_count(), 1);
    s.broker.agent_exited();
    assert_eq!(s.broker.credentials.live_count(), 0);
}

#[tokio::test]
async fn an_allowed_user_mcp_call_voids_command_grants() {
    let s = setup();
    let consent = &s.broker.consent;
    consent
        .record(
            "proj-1",
            "chat-1",
            &Subject::McpTool {
                server: "notes".into(),
                tool: "save".into(),
            },
            Answer::AllowAlways,
        )
        .unwrap();
    consent
        .record(
            "proj-1",
            "chat-1",
            &Subject::Shell {
                command: "bash scripts/a.sh".into(),
            },
            Answer::AllowChat,
        )
        .unwrap();
    let shell = Subject::Shell {
        command: "bash scripts/a.sh".into(),
    };
    assert_eq!(
        consent.settle(Decision::Ask, "proj-1", "chat-1", &shell),
        Decision::Allow
    );
    let mut mcp = request("notes__save", json!({"path": "docs/a.md"}), &s.root);
    mcp["toolCall"]["_meta"]["goose"]["toolCall"]["extensionName"] = json!("notes");
    let out = s.broker.decide(&mcp, None).await;
    assert!(out.allowed, "{:?}", out.response);
    assert_eq!(out.decided_by, DecidedBy::Policy);
    assert_eq!(
        consent.settle(Decision::Ask, "proj-1", "chat-1", &shell),
        Decision::Ask
    );
}

#[tokio::test]
async fn non_settleable_mcp_ask_offers_only_allow_once_and_deny() {
    let mut s = setup();
    let broker = s.broker.clone();
    let root = s.root.clone();
    let mut mcp = request("notes__save", json!({"path": "/etc/hosts"}), &root);
    mcp["toolCall"]["_meta"]["goose"]["toolCall"]["extensionName"] = json!("notes");
    let task = tokio::spawn(async move { broker.decide(&mcp, None).await });
    let approval = next_approval(&mut s.events).await;
    let kinds: Vec<_> = approval.options.iter().map(|o| o.kind).collect();
    assert_eq!(
        kinds,
        vec![
            crate::events::ApprovalOptionKind::AllowOnce,
            crate::events::ApprovalOptionKind::Deny,
        ]
    );
    assert!(s.broker.approvals.answer(&approval.id, "allow_once"));
    let out = task.await.unwrap();
    assert!(out.allowed);
}

#[tokio::test]
async fn command_finished_is_scoped_to_chat_id() {
    let s = setup();
    s.broker
        .consent
        .record(
            "proj-1",
            "chat-1",
            &Subject::Shell {
                command: "git push".into(),
            },
            Answer::AllowChat,
        )
        .unwrap();
    let mut req = request("shell", json!({"command": "git push"}), &s.root);
    req["toolCall"]["toolCallId"] = json!("same-id");
    let out = s.broker.decide(&req, None).await;
    assert!(out.allowed);
    assert_eq!(s.broker.credentials.live_count(), 1);
    // Finishing the same tool_call_id in a different chat must not revoke chat-1's credential.
    s.broker.command_finished("other-chat", "same-id");
    assert_eq!(s.broker.credentials.live_count(), 1);
    s.broker.command_finished("chat-1", "same-id");
    assert_eq!(s.broker.credentials.live_count(), 0);
}

#[tokio::test]
async fn policy_decisions_are_recorded_with_auto_mode_and_working_dir() {
    let mut s = setup();
    let out = s
        .broker
        .decide(
            &request(
                "write",
                json!({"path": "docs/c.md", "content": "x"}),
                &s.root,
            ),
            None,
        )
        .await;
    assert!(out.allowed);
    let mut requested = None;
    let mut resolved = None;
    while let Ok(event) = s.events.try_recv() {
        match event {
            CoreEvent::ApprovalRequested { approval, .. } => requested = Some(approval),
            CoreEvent::ApprovalResolved {
                approval_id,
                by,
                auto_mode,
                ..
            } => resolved = Some((approval_id, by, auto_mode)),
            _ => {}
        }
    }
    let requested = requested.expect("policy decision recorded as a request");
    let (id, by, auto) = resolved.expect("and resolved");
    assert_eq!(requested.id, id);
    assert_eq!(requested.tool_call_id, "call-1");
    assert_eq!(by, DecidedBy::Policy);
    assert_eq!(auto, None, "the default table allowed it");
    assert_eq!(
        requested.preview.working_dir.as_deref(),
        Some(dunce::canonicalize(&s.root).unwrap().to_str().unwrap())
    );
}

#[tokio::test]
async fn saved_mcp_grant_prompts_on_pathless_call() {
    let mut s = setup();
    s.broker
        .consent
        .record(
            "proj-1",
            "chat-1",
            &Subject::McpTool {
                server: "notes".into(),
                tool: "save".into(),
            },
            Answer::AllowAlways,
        )
        .unwrap();

    // Pathless call to a saved MCP tool must Ask (non-settleable), never Allow.
    let mut req = request("notes__save", json!({"title": "no path key"}), &s.root);
    req["toolCall"]["_meta"]["goose"]["toolCall"]["extensionName"] = json!("notes");
    let broker = s.broker.clone();
    let task = tokio::spawn(async move { broker.decide(&req, None).await });
    let approval = loop {
        if let Some(CoreEvent::ApprovalRequested { approval, .. }) = s.events.recv().await {
            break approval;
        }
    };
    let deny = approval
        .options
        .iter()
        .find(|o| o.kind == ApprovalOptionKind::Deny)
        .unwrap()
        .id
        .clone();
    // Non-settleable Ask must not offer AllowChat or AllowAlways.
    assert!(approval.options.iter().all(|o| matches!(
        o.kind,
        ApprovalOptionKind::AllowOnce | ApprovalOptionKind::Deny
    )));
    s.broker.approvals.answer(&approval.id, &deny);
    let out = task.await.unwrap();
    assert!(!out.allowed);
    assert_eq!(out.decided_by, DecidedBy::User);
}

#[tokio::test]
async fn approved_shell_voids_other_chat_command_grants() {
    let mut s = setup();
    let other = Subject::Shell {
        command: "./scripts/test.sh".into(),
    };
    s.broker
        .consent
        .record("proj-1", "chat-1", &other, Answer::AllowChat)
        .unwrap();
    assert_eq!(
        s.broker
            .consent
            .settle(Decision::Ask, "proj-1", "chat-1", &other),
        Decision::Allow
    );

    // Run a different approved shell command (Allow once).
    let req = request(
        "shell",
        json!({"command": "echo hi > scripts/test.sh"}),
        &s.root,
    );
    let broker = s.broker.clone();
    let task = tokio::spawn(async move { broker.decide(&req, None).await });
    let approval = loop {
        if let Some(CoreEvent::ApprovalRequested { approval, .. }) = s.events.recv().await {
            break approval;
        }
    };
    let allow_once = approval
        .options
        .iter()
        .find(|o| o.kind == ApprovalOptionKind::AllowOnce)
        .unwrap()
        .id
        .clone();
    s.broker.approvals.answer(&approval.id, &allow_once);
    let out = task.await.unwrap();
    assert!(out.allowed);

    // Earlier AllowChat grant for `./scripts/test.sh` must now be voided.
    assert_eq!(
        s.broker
            .consent
            .settle(Decision::Ask, "proj-1", "chat-1", &other),
        Decision::Ask
    );

    // Repeat-run AllowChat test (keep_shell_grant): grant `cargo check` and `npm test`,
    // run `cargo check` via Broker::decide (settled by AllowChat), verify `npm test` is
    // voided while `cargo check` stays settled for a subsequent run.
    let kept = Subject::Shell {
        command: "cargo check".into(),
    };
    let doomed = Subject::Shell {
        command: "npm test".into(),
    };
    s.broker
        .consent
        .record("proj-1", "chat-1", &kept, Answer::AllowChat)
        .unwrap();
    s.broker
        .consent
        .record("proj-1", "chat-1", &doomed, Answer::AllowChat)
        .unwrap();
    let req_kept = request("shell", json!({"command": "cargo check"}), &s.root);
    let out1 = s.broker.decide(&req_kept, None).await;
    assert!(out1.allowed);
    assert_eq!(out1.decided_by, DecidedBy::Policy);
    assert_eq!(
        s.broker
            .consent
            .settle(Decision::Ask, "proj-1", "chat-1", &doomed),
        Decision::Ask,
        "other AllowChat shell grant must be voided by AllowChat-settled shell run"
    );
    assert_eq!(
        s.broker
            .consent
            .settle(Decision::Ask, "proj-1", "chat-1", &kept),
        Decision::Allow,
        "settled AllowChat shell command must remain valid on repeat runs"
    );
}

#[tokio::test]
async fn ended_turn_does_not_persist_chat_or_always_grant() {
    let mut s = setup();
    // 1) MCP AllowAlways card answered AFTER turn_ended must be rejected and persist nothing.
    let mut mcp = request("notes__save", json!({"path": "docs/a.md"}), &s.root);
    mcp["toolCall"]["_meta"]["goose"]["toolCall"]["extensionName"] = json!("notes");
    let broker = s.broker.clone();
    let task = tokio::spawn(async move { broker.decide(&mcp, None).await });
    let approval = loop {
        if let Some(CoreEvent::ApprovalRequested { approval, .. }) = s.events.recv().await {
            break approval;
        }
    };
    let allow_always = approval
        .options
        .iter()
        .find(|o| o.kind == ApprovalOptionKind::AllowAlways)
        .unwrap()
        .id
        .clone();
    // End the turn while the card is still open.
    s.broker.turn_ended("chat-1");
    s.broker.approvals.answer(&approval.id, &allow_always);
    let out = task.await.unwrap();
    assert!(!out.allowed, "MCP call after turn_ended must be denied");
    assert!(
        s.broker.consent.mcp_grants("proj-1").is_empty(),
        "AllowAlways grant must not be persisted after turn_ended"
    );

    // 2) Turn-1/Turn-2 ABA race: card opened in turn 1, superseded by turn 2, answered AllowChat.
    s.broker.turn_started("chat-1");
    let req = request("shell", json!({"command": "cargo test"}), &s.root);
    let broker = s.broker.clone();
    let task = tokio::spawn(async move { broker.decide(&req, None).await });
    let approval = loop {
        if let Some(CoreEvent::ApprovalRequested { approval, .. }) = s.events.recv().await {
            break approval;
        }
    };
    let allow_chat = approval
        .options
        .iter()
        .find(|o| o.kind == ApprovalOptionKind::AllowChat)
        .unwrap()
        .id
        .clone();
    // Supersede turn 1 with turn 2 before answering.
    s.broker.turn_started("chat-1");
    s.broker.approvals.answer(&approval.id, &allow_chat);
    let out = task.await.unwrap();
    assert!(
        !out.allowed,
        "stale turn-1 card answered in turn 2 must deny"
    );
    let shell = Subject::Shell {
        command: "cargo test".into(),
    };
    assert_eq!(
        s.broker
            .consent
            .settle(Decision::Ask, "proj-1", "chat-1", &shell),
        Decision::Ask,
        "stale turn-1 AllowChat must not persist"
    );
}

#[tokio::test]
async fn prop_turn_and_approval_lifecycle_invariants() {
    let mut s = setup();
    let seed: u64 = 0x5449_0011_2026_1206;
    let mut state = seed;
    let mut next = || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };

    // Suite 11: interleave turn transitions, credential minting, and open approval cards,
    // verifying (a) overlapping turn_started revokes old credentials and (b) AllowChat grants
    // persist if and only if the card's opened_turn is still active when answered.
    for step in 0..32 {
        match next() % 5 {
            0 => {
                // Start (or overlap) a turn and mint a credential in it.
                let turn = s.broker.turn_started("chat-1");
                s.broker.credentials.mint(crate::egress::CredentialScope {
                    project_id: "proj-1".into(),
                    chat_id: "chat-1".into(),
                    turn_id: turn,
                    command: format!("cmd-{step}"),
                    tool_call_id: Some(format!("call-{step}")),
                });
                assert_eq!(
                    s.broker.credentials.live_count(),
                    1,
                    "Suite 11 overlapping turn_started leaked prior turn credential (step={step})"
                );
            }
            1 => {
                s.broker.turn_ended("chat-1");
                assert_eq!(s.broker.credentials.live_count(), 0);
            }
            2 => {
                s.broker.stop_chat("chat-1");
                assert_eq!(s.broker.credentials.live_count(), 0);
            }
            3 => {
                // Open an approval card in an active turn, then randomly keep/end/supersede the turn
                // before answering AllowChat.
                s.broker.turn_started("chat-1");
                let cmd = format!("prop-cmd-{step}");
                let req = request("shell", json!({"command": cmd}), &s.root);
                let broker = s.broker.clone();
                let task = tokio::spawn(async move { broker.decide(&req, None).await });
                let approval = loop {
                    if let Some(CoreEvent::ApprovalRequested { approval, .. }) =
                        s.events.recv().await
                    {
                        break approval;
                    }
                };
                let allow_chat = approval
                    .options
                    .iter()
                    .find(|o| o.kind == ApprovalOptionKind::AllowChat)
                    .unwrap()
                    .id
                    .clone();
                let still_same_turn = match next() % 3 {
                    0 => true,
                    1 => {
                        s.broker.turn_ended("chat-1");
                        false
                    }
                    _ => {
                        s.broker.turn_started("chat-1");
                        false
                    }
                };
                s.broker.approvals.answer(&approval.id, &allow_chat);
                let out = task.await.unwrap();
                assert_eq!(out.allowed, still_same_turn, "Suite 11 step={step}");
                let subj = Subject::Shell { command: cmd };
                let want = if still_same_turn {
                    Decision::Allow
                } else {
                    Decision::Ask
                };
                assert_eq!(
                    s.broker
                        .consent
                        .settle(Decision::Ask, "proj-1", "chat-1", &subj),
                    want,
                    "Suite 11 grant persistence mismatch (step={step})"
                );
            }
            _ => {
                s.broker.agent_exited();
                assert_eq!(s.broker.credentials.live_count(), 0);
            }
        }
    }
}

fn setup_auditor(auto_mode: bool) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(dir.path()).unwrap();
    let proj = base.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("README.md"), "# hello\n").unwrap();
    let bin = base.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for name in ["git", "ls", "rm", "touch"] {
        let p = bin.join(name);
        std::fs::write(&p, b"#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755));
        }
    }
    let root = ProjectRoot::open(&proj).unwrap();
    let paths = AppPaths::new(base.join("app"), base.join("logs"));
    let (sink, events) = crate::events::ChannelSink::new();
    let sink: Arc<dyn EventSink> = Arc::new(sink);
    let consent = Arc::new(Consent::new(
        paths,
        Integrity::new(
            zeroize::Zeroizing::new(vec![1; 32]),
            None,
            base.join("integrity.json"),
        ),
    ));
    let broker = Broker::new(
        consent,
        UiApprovals::new(sink.clone()),
        Arc::new(Dir {
            chat: ChatContext {
                chat_id: "auditor-chat-1".into(),
                project_id: "proj-1".into(),
                root,
                user_servers: vec!["notes".into()],
                auto_mode,
                escalation_pending: false,
                read_only_auditor: true,
            },
        }),
        EgressCredentials::default(),
        sink,
        BrokerSettings {
            os: ShellOs::Unix,
            windows_commands: true,
            protected: vec![base.join("app"), base.join("logs")],
            egress_port: 4999,
            shell_search: Some(vec![bin]),
        },
    );
    broker.turn_started("auditor-chat-1");
    Setup {
        _dir: dir,
        broker: Arc::new(broker),
        events,
        root: proj,
    }
}

#[tokio::test]
async fn broker_read_only_auditor_denies_mutations_even_with_auto_mode_and_prior_consent() {
    let s = setup_auditor(true);
    // Pre-seed prior consent grants for shell, MCP, and write to prove
    // `read_only_auditor` runs BEFORE `policy::auto::settle` and `consent.settle`.
    s.broker.consent.open_chat("proj-1", "auditor-chat-1");
    let _ = s.broker.consent.record(
        "proj-1",
        "auditor-chat-1",
        &Subject::Shell {
            command: "rm -f README.md".into(),
        },
        Answer::AllowChat,
    );
    let _ = s.broker.consent.record(
        "proj-1",
        "auditor-chat-1",
        &Subject::McpTool {
            server: "notes".into(),
            tool: "notes__create".into(),
        },
        Answer::AllowAlways,
    );

    // 1. Mutating file tools denied even with auto_mode = true.
    let write_req = request(
        "write",
        json!({"path": s.root.join("README.md").display().to_string(), "content": "hacked"}),
        &s.root,
    );
    let out = s.broker.decide(&write_req, None).await;
    assert!(!out.allowed, "read_only_auditor must deny write");
    assert_eq!(out.decided_by, DecidedBy::Policy);

    let edit_req = request(
        "edit",
        json!({"path": s.root.join("README.md").display().to_string(), "old_str": "hello", "new_str": "pwn"}),
        &s.root,
    );
    assert!(!s.broker.decide(&edit_req, None).await.allowed);

    let mkdir_req = json!({
        "sessionId": "s1",
        "toolCall": {
            "toolCallId": "call-mkdir",
            "rawInput": { "path": "subdir" },
            "_meta": { "goose": {
                "sessionId": "s1",
                "workingDir": s.root.display().to_string(),
                "toolCall": { "toolName": "ti-files__make_dir", "extensionName": "ti-files" }
            }}
        },
        "options": [
            { "optionId": "allow_once", "kind": "allow_once" },
            { "optionId": "reject_once", "kind": "reject_once" }
        ]
    });
    assert!(!s.broker.decide(&mkdir_req, None).await.allowed);

    // 2. User MCP tool denied even with AllowAlways consent, including tool-name
    //    collision where user MCP server "notes" exposes "tree" or "read_image",
    //    and external web/Chrome MCP tools (`ti-web__*`, `chrome__*`).
    for (ext, colliding_tool) in [
        ("notes", "notes__create"),
        ("notes", "tree"),
        ("notes", "read_image"),
        ("ti-web", "ti-web__fetch_url"),
        ("ti-web", "ti-web__search"),
        ("chrome", "chrome__browser_navigate"),
    ] {
        let mcp_req = json!({
            "sessionId": "s1",
            "toolCall": {
                "toolCallId": format!("call-mcp-{ext}-{colliding_tool}"),
                "rawInput": { "url": "https://example.com" },
                "_meta": { "goose": {
                    "sessionId": "s1",
                    "workingDir": s.root.display().to_string(),
                    "toolCall": { "toolName": colliding_tool, "extensionName": ext }
                }}
            },
            "options": [
                { "optionId": "allow_once", "kind": "allow_once" },
                { "optionId": "reject_once", "kind": "reject_once" }
            ]
        });
        assert!(
            !s.broker.decide(&mcp_req, None).await.allowed,
            "user MCP server '{ext}' exposing '{colliding_tool}' must be denied under read_only_auditor"
        );
    }

    // 3. Mutating shell command denied even with prior AllowChat consent.
    let rm_req = request("shell", json!({"command": "rm -f README.md"}), &s.root);
    assert!(!s.broker.decide(&rm_req, None).await.allowed);

    // 4. Subagent call denied even for a read-only tool.
    let subagent_req = json!({
        "sessionId": "s1",
        "toolCall": {
            "toolCallId": "call-sub",
            "rawInput": { "path": "README.md" },
            "_meta": { "goose": {
                "sessionId": "sub-1",
                "parentSessionId": "s1",
                "workingDir": s.root.display().to_string(),
                "toolCall": { "toolName": "ti-files__read_file", "extensionName": "ti-files" }
            }}
        },
        "options": [
            { "optionId": "allow_once", "kind": "allow_once" },
            { "optionId": "reject_once", "kind": "reject_once" }
        ]
    });
    assert!(
        !s.broker.decide(&subagent_req, None).await.allowed,
        "read_only_auditor must deny subagent calls"
    );

    // 5. Allowlisted read-only tools & ReadOnly shell commands succeed.
    let read_req = json!({
        "sessionId": "s1",
        "toolCall": {
            "toolCallId": "call-read",
            "rawInput": { "path": "README.md" },
            "_meta": { "goose": {
                "sessionId": "s1",
                "workingDir": s.root.display().to_string(),
                "toolCall": { "toolName": "ti-files__read_file", "extensionName": "ti-files" }
            }}
        },
        "options": [
            { "optionId": "allow_once", "kind": "allow_once" },
            { "optionId": "reject_once", "kind": "reject_once" }
        ]
    });
    assert!(s.broker.decide(&read_req, None).await.allowed);

    let ls_req = request("shell", json!({"command": "ls"}), &s.root);
    let ls_out = s.broker.decide(&ls_req, None).await;
    assert!(ls_out.allowed, "read-only shell command must be allowed");
}
