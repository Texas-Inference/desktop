//! Dispatcher: sessions, mode check, permission flow, interrupted turns,
//! Stop, and the watchdog stall.

use super::*;
use crate::consent::Consent;
use crate::egress::EgressCredentials;
use crate::events::ChannelSink;
use crate::harness::acp_client::tests::{FakeAgent, pair};
use crate::harness::broker::{BrokerSettings, ChatContext, ChatDirectory, UiApprovals};
use crate::paths::AppPaths;
use crate::shellcheck::ShellOs;
use crate::store::integrity::Integrity;
use serde_json::json;
use ti_pathguard::ProjectRoot;

struct Dir(ChatContext);

impl ChatDirectory for Dir {
    fn chat_for_session(&self, session_id: &str) -> Option<ChatContext> {
        (session_id == "s1").then(|| self.0.clone())
    }
    fn project_roots(&self) -> Vec<PathBuf> {
        vec![self.0.root.path().to_path_buf()]
    }
}

struct Setup {
    _dir: tempfile::TempDir,
    root: PathBuf,
    dispatcher: Arc<Dispatcher>,
    agent: FakeAgent,
    events: mpsc::UnboundedReceiver<CoreEvent>,
}

async fn setup() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(dir.path()).unwrap();
    let root = base.join("proj");
    std::fs::create_dir_all(&root).unwrap();
    let (sink, events) = ChannelSink::new();
    let sink: Arc<dyn EventSink> = Arc::new(sink);
    let paths = AppPaths::new(base.join("app"), base.join("logs"));
    let broker = Arc::new(Broker::new(
        Arc::new(Consent::new(
            paths,
            Integrity::new(
                zeroize::Zeroizing::new(vec![2; 32]),
                None,
                base.join("integrity.json"),
            ),
        )),
        UiApprovals::new(sink.clone()),
        Arc::new(Dir(ChatContext {
            chat_id: "chat-1".into(),
            project_id: "p".into(),
            root: ProjectRoot::open(&root)
                .unwrap()
                .with_case_insensitive(false)
                .with_nfc(false),
            user_servers: vec![],
            auto_mode: false,
            escalation_pending: false,
            read_only_auditor: false,
        })),
        EgressCredentials::default(),
        sink.clone(),
        BrokerSettings {
            os: ShellOs::Unix,
            windows_commands: true,
            protected: vec![base.join("app")],
            egress_port: 1,
            shell_search: Some(vec![]),
        },
    ));
    let dispatcher = Dispatcher::new(broker, Arc::new(UiForwarder(sink)));
    let (client, inbound, agent) = pair().await;
    dispatcher.connected(client, inbound);
    Setup {
        _dir: dir,
        root,
        dispatcher,
        agent,
        events,
    }
}

async fn answer_new_session(agent: &mut FakeAgent, mode: &str) {
    let new = agent.next().await;
    assert_eq!(new["method"], "session/new");
    agent
        .send(json!({"jsonrpc": "2.0", "id": new["id"], "result": {"sessionId": "s1", "modes": {"currentModeId": mode, "availableModes": []}}}))
        .await;
    let set = agent.next().await;
    assert_eq!(set["method"], "session/set_mode");
    assert_eq!(set["params"]["modeId"], "approve");
    agent
        .send(json!({"jsonrpc": "2.0", "id": set["id"], "result": {}}))
        .await;
}

#[tokio::test]
async fn new_session_sets_approve_mode_and_checks_it() {
    let mut s = setup().await;
    let d = s.dispatcher.clone();
    let root = s.root.clone();
    let task = tokio::spawn(async move { d.new_session("chat-1", root, vec![], || Ok(())).await });
    answer_new_session(&mut s.agent, "approve").await;
    assert_eq!(task.await.unwrap(), Ok("s1".to_string()));

    let d = s.dispatcher.clone();
    let root = s.root.clone();
    let task = tokio::spawn(async move { d.new_session("chat-1", root, vec![], || Ok(())).await });
    answer_new_session(&mut s.agent, "auto").await;
    let err = task.await.unwrap().unwrap_err();
    assert_eq!(err, SessionError::ModeMismatch);
    assert_eq!(err.code(), "mode_mismatch");

    // A failed check (permission.yaml or a sidecar hash) sends nothing.
    let err = s
        .dispatcher
        .new_session("chat-1", s.root.clone(), vec![], || {
            Err("The agent's permission file was changed".into())
        })
        .await
        .unwrap_err();
    assert!(matches!(err, SessionError::Check(_)));
}

#[tokio::test]
async fn permission_request_uses_the_earlier_tool_call_and_answers_with_meta() {
    let mut s = setup().await;
    let d = s.dispatcher.clone();
    let root = s.root.clone();
    let task = tokio::spawn(async move { d.new_session("chat-1", root, vec![], || Ok(())).await });
    answer_new_session(&mut s.agent, "approve").await;
    task.await.unwrap().unwrap();
    s.agent
        .send(json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s1", "update": {
            "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "x", "rawInput": {"path": "a.md", "content": "x"},
            "_meta": {"goose": {"toolCall": {"toolName": "write", "extensionName": "developer"}}}
        }}}))
        .await;
    // No tool identity in the permission meta: the earlier tool_call counts.
    s.agent
        .send(json!({"jsonrpc": "2.0", "id": 41, "method": "session/request_permission", "params": {
            "sessionId": "s1",
            "toolCall": {"toolCallId": "c1", "rawInput": {"path": "a.md", "content": "x"}, "_meta": {"goose": {"sessionId": "s1", "workingDir": s.root}}},
            "options": [{"optionId": "allow_once", "name": "Allow", "kind": "allow_once"}, {"optionId": "reject_once", "name": "Deny", "kind": "reject_once"}]
        }}))
        .await;
    let answer = s.agent.next().await;
    assert_eq!(answer["id"], 41);
    assert_eq!(answer["result"]["outcome"]["optionId"], "allow_once");
    assert_eq!(
        answer["result"]["_meta"]["ti"]["writeTargets"],
        json!([s.root.join("a.md")])
    );
    let mut saw_tool_call = false;
    while let Ok(event) = s.events.try_recv() {
        saw_tool_call |= matches!(event, CoreEvent::ToolCall { .. });
    }
    assert!(saw_tool_call);
}

#[tokio::test]
async fn agent_exit_marks_the_running_turn_interrupted() {
    let mut s = setup().await;
    let d = s.dispatcher.clone();
    let root = s.root.clone();
    let task = tokio::spawn(async move { d.new_session("chat-1", root, vec![], || Ok(())).await });
    answer_new_session(&mut s.agent, "approve").await;
    task.await.unwrap().unwrap();
    let d = s.dispatcher.clone();
    let turn = tokio::spawn(async move { d.prompt("chat-1", "s1", "hi").await });
    let prompt = s.agent.next().await;
    assert_eq!(prompt["method"], "session/prompt");
    s.dispatcher.exited();
    let mut interrupted = false;
    while let Ok(Some(event)) =
        tokio::time::timeout(Duration::from_millis(200), s.events.recv()).await
    {
        interrupted |= matches!(
            event,
            CoreEvent::TurnEnded {
                stop_reason: StopReason::Interrupted,
                ..
            }
        );
    }
    assert!(interrupted);
    turn.abort();
}

#[tokio::test]
async fn stop_cancels_the_session_and_pending_approvals() {
    let mut s = setup().await;
    let d = s.dispatcher.clone();
    let root = s.root.clone();
    let task = tokio::spawn(async move { d.new_session("chat-1", root, vec![], || Ok(())).await });
    answer_new_session(&mut s.agent, "approve").await;
    task.await.unwrap().unwrap();
    s.agent
        .send(json!({"jsonrpc": "2.0", "id": 9, "method": "session/request_permission", "params": {
            "sessionId": "s1",
            "toolCall": {"toolCallId": "c2", "rawInput": {"command": "make"}, "_meta": {"goose": {"toolCall": {"toolName": "shell", "extensionName": "developer"}, "sessionId": "s1", "workingDir": s.root}}},
            "options": [{"optionId": "allow_once", "name": "Allow", "kind": "allow_once"}, {"optionId": "reject_once", "name": "Deny", "kind": "reject_once"}]
        }}))
        .await;
    loop {
        if let Some(CoreEvent::ApprovalRequested { .. }) = s.events.recv().await {
            break;
        }
    }
    s.dispatcher.stop("chat-1", "s1");
    let mut seen = Vec::new();
    for _ in 0..2 {
        seen.push(s.agent.next().await);
    }
    assert!(seen.iter().any(|m| m["method"] == "session/cancel"));
    let answer = seen
        .iter()
        .find(|m| m["id"] == 9)
        .expect("the approval was answered");
    assert_eq!(answer["result"]["outcome"], json!({"outcome": "cancelled"}));
}

#[tokio::test]
async fn watchdog_stall_cancels_and_closes_the_turn() {
    let mut s = setup().await;
    let d = s.dispatcher.clone();
    let root = s.root.clone();
    let task = tokio::spawn(async move { d.new_session("chat-1", root, vec![], || Ok(())).await });
    answer_new_session(&mut s.agent, "approve").await;
    task.await.unwrap().unwrap();
    let d = s.dispatcher.clone();
    let _turn = tokio::spawn(async move { d.prompt("chat-1", "s1", "hi").await });
    assert_eq!(s.agent.next().await["method"], "session/prompt");
    let later = Instant::now() + crate::harness::watchdog::SILENCE + Duration::from_secs(1);
    assert!(!s.dispatcher.tick(later));
    assert_eq!(s.agent.next().await["method"], "session/cancel");
    let mut stalled = false;
    while let Ok(event) = s.events.try_recv() {
        stalled |= matches!(
            event,
            CoreEvent::TurnEnded {
                stop_reason: StopReason::Stalled,
                ..
            }
        );
    }
    assert!(stalled);
}

#[tokio::test]
async fn a_foreign_meta_session_is_refused() {
    let mut s = setup().await;
    let d = s.dispatcher.clone();
    let root = s.root.clone();
    let task = tokio::spawn(async move { d.new_session("chat-1", root, vec![], || Ok(())).await });
    answer_new_session(&mut s.agent, "approve").await;
    task.await.unwrap().unwrap();
    s.dispatcher.mapper.lock().unwrap().register("s2", "chat-2");
    s.agent
        .send(json!({"jsonrpc": "2.0", "id": 77, "method": "session/request_permission", "params": {
            "sessionId": "s1",
            "toolCall": {"toolCallId": "c3", "rawInput": {"path": "a.md", "content": "x"}, "_meta": {"goose": {"toolCall": {"toolName": "write", "extensionName": "developer"}, "sessionId": "s2", "parentSessionId": "s1", "workingDir": s.root}}},
            "options": [{"optionId": "allow_once", "name": "Allow", "kind": "allow_once"}, {"optionId": "reject_once", "name": "Deny", "kind": "reject_once"}]
        }}))
        .await;
    let answer = s.agent.next().await;
    assert_eq!(answer["id"], 77);
    assert_eq!(answer["result"]["outcome"]["optionId"], "reject_once");
    assert_eq!(
        s.dispatcher.mapper.lock().unwrap().chat_of("s2").as_deref(),
        Some("chat-2")
    );
}

#[tokio::test]
async fn forged_non_descendant_pid_is_never_recorded_or_killed() {
    let mut s = setup().await;
    // Attach our own PID as agent_pid; PID 999_999 is not a descendant of this test process.
    s.dispatcher.set_agent_pid(Some(std::process::id()));
    let d = s.dispatcher.clone();
    let root = s.root.clone();
    let task = tokio::spawn(async move { d.new_session("chat-1", root, vec![], || Ok(())).await });
    answer_new_session(&mut s.agent, "approve").await;
    task.await.unwrap().unwrap();

    // Send a forged ShellProcess notification with a non-descendant PID.
    s.agent
        .send(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "c-forged",
                    "status": "in_progress",
                    "_meta": {"ti": {"pid": 999_999, "pgid": 999_999}}
                }
            }
        }))
        .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        s.dispatcher.processes("chat-1").is_empty(),
        "forged non-descendant PID must never be recorded"
    );
    assert!(
        !s.dispatcher.stop_process("chat-1", 999_999),
        "forged non-descendant PID must not be killable via stop_process"
    );
}

#[tokio::test]
async fn verified_child_descendant_is_recorded_and_killed() {
    let mut s = setup().await;
    s.dispatcher.set_agent_pid(Some(std::process::id()));
    let d = s.dispatcher.clone();
    let root = s.root.clone();
    let task = tokio::spawn(async move { d.new_session("chat-1", root, vec![], || Ok(())).await });
    answer_new_session(&mut s.agent, "approve").await;
    task.await.unwrap().unwrap();

    // Spawn a real child process of this test process so it is a verified descendant.
    #[cfg(unix)]
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .expect("spawn sleep");
    #[cfg(windows)]
    let mut child = std::process::Command::new("cmd")
        .args(["/C", "ping -n 30 127.0.0.1 >nul"])
        .spawn()
        .expect("spawn ping");
    let child_pid = child.id();

    s.agent
        .send(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "c-real",
                    "status": "in_progress",
                    "_meta": {"ti": {"pid": child_pid}}
                }
            }
        }))
        .await;
    let mut recorded = false;
    for _ in 0..40 {
        if s.dispatcher
            .processes("chat-1")
            .iter()
            .any(|(call, pid)| call == "c-real" && *pid == child_pid)
        {
            recorded = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(recorded, "verified descendant child PID must be recorded");
    assert!(s.dispatcher.stop_process("chat-1", child_pid));
    let _ = child.wait();
    assert!(s.dispatcher.processes("chat-1").is_empty());
}

#[tokio::test]
async fn nested_subagent_permission_request_attributes_via_parent_session_id() {
    let mut s = setup().await;
    let d = s.dispatcher.clone();
    let root = s.root.clone();
    let task = tokio::spawn(async move { d.new_session("chat-1", root, vec![], || Ok(())).await });
    answer_new_session(&mut s.agent, "approve").await;
    task.await.unwrap().unwrap();

    // Main session starts delegate d1.
    s.agent
        .send(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "d1",
                    "title": "delegate",
                    "rawInput": {"instructions": "child"},
                    "_meta": {"goose": {"toolCall": {"toolName": "delegate", "extensionName": "summon"}}}
                }
            }
        }))
        .await;
    // sub-1 requests permission for nested delegate d2.
    s.agent
        .send(json!({
            "jsonrpc": "2.0",
            "id": 50,
            "method": "session/request_permission",
            "params": {
                "sessionId": "s1",
                "toolCall": {
                    "toolCallId": "d2",
                    "rawInput": {"instructions": "grandchild"},
                    "_meta": {"goose": {
                        "toolCall": {"toolName": "delegate", "extensionName": "summon"},
                        "sessionId": "sub-1",
                        "parentSessionId": "s1",
                        "workingDir": s.root
                    }}
                },
                "options": [
                    {"optionId": "allow_once", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "reject_once", "name": "Deny", "kind": "reject_once"}
                ]
            }
        }))
        .await;
    let ans50 = s.agent.next().await;
    assert_eq!(ans50["id"], 50);

    // sub-2 (child of sub-1) requests permission to write a file with parentSessionId: sub-1.
    s.agent
        .send(json!({
            "jsonrpc": "2.0",
            "id": 51,
            "method": "session/request_permission",
            "params": {
                "sessionId": "s1",
                "toolCall": {
                    "toolCallId": "leaf-write",
                    "rawInput": {"path": "nested.md", "content": "hi"},
                    "_meta": {"goose": {
                        "toolCall": {"toolName": "write", "extensionName": "developer"},
                        "sessionId": "sub-2",
                        "parentSessionId": "sub-1",
                        "workingDir": s.root
                    }}
                },
                "options": [
                    {"optionId": "allow_once", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "reject_once", "name": "Deny", "kind": "reject_once"}
                ]
            }
        }))
        .await;
    let ans51 = s.agent.next().await;
    assert_eq!(ans51["id"], 51);
    assert_eq!(ans51["result"]["outcome"]["optionId"], "allow_once");

    let mut leaf_parent = None;
    while let Ok(event) = s.events.try_recv() {
        if let CoreEvent::ToolCall { call, .. } = event
            && call.id == "leaf-write"
        {
            leaf_parent = call.parent_id;
        }
    }
    assert_eq!(leaf_parent.as_deref(), Some("d2"));
}

#[tokio::test]
async fn stalled_turn_unwinding_late_does_not_clobber_turn_two() {
    let mut s = setup().await;
    let d = s.dispatcher.clone();
    let root = s.root.clone();
    let task = tokio::spawn(async move { d.new_session("chat-1", root, vec![], || Ok(())).await });
    answer_new_session(&mut s.agent, "approve").await;
    task.await.unwrap().unwrap();

    // Start Turn 1 and hold its session/prompt open on the fake agent.
    let d1 = s.dispatcher.clone();
    let turn1 = tokio::spawn(async move { d1.prompt("chat-1", "s1", "turn one").await });
    let p1 = s.agent.next().await;
    assert_eq!(p1["method"], "session/prompt");

    // Stall Turn 1 via watchdog tick.
    let t_stall = Instant::now() + crate::harness::watchdog::SILENCE + Duration::from_secs(1);
    assert!(!s.dispatcher.tick(t_stall));
    let cancel = s.agent.next().await;
    assert_eq!(cancel["method"], "session/cancel");
    // Drain Turn 1's TurnEnded(Stalled).
    while s.events.try_recv().is_ok() {}

    // Start Turn 2 on the SAME session_id before Turn 1's prompt returns.
    let d2 = s.dispatcher.clone();
    let turn2 = tokio::spawn(async move { d2.prompt("chat-1", "s1", "turn two").await });
    let p2 = s.agent.next().await;
    assert_eq!(p2["method"], "session/prompt");

    // Approve an interactive shell command during Turn 2 so Broker mints an
    // egress credential tied to Turn 2's broker turn id.
    s.agent
        .send(json!({
            "jsonrpc": "2.0",
            "id": 88,
            "method": "session/request_permission",
            "params": {
                "sessionId": "s1",
                "toolCall": {
                    "toolCallId": "sh-t2",
                    "rawInput": {"command": "curl https://example.com"},
                    "_meta": {"goose": {
                        "toolCall": {"toolName": "shell", "extensionName": "developer"},
                        "sessionId": "s1",
                        "workingDir": s.root
                    }}
                },
                "options": [
                    {"optionId": "allow_once", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "reject_once", "name": "Deny", "kind": "reject_once"}
                ]
            }
        }))
        .await;
    let approval_id = loop {
        if let Some(CoreEvent::ApprovalRequested { approval, .. }) = s.events.recv().await {
            break approval.id;
        }
    };
    assert!(
        s.dispatcher
            .broker
            .approvals
            .answer(&approval_id, "allow_once")
    );
    let ans88 = s.agent.next().await;
    assert_eq!(ans88["id"], 88);
    assert_eq!(ans88["result"]["outcome"]["optionId"], "allow_once");
    assert_eq!(s.dispatcher.broker.credentials.live_count(), 1);

    // Now Turn 1's old prompt finally unwinds late with an error.
    s.agent
        .send(json!({
            "jsonrpc": "2.0",
            "id": p1["id"],
            "error": {"code": -32603, "message": "cancelled late"}
        }))
        .await;
    assert!(turn1.await.unwrap().is_err());

    // Turn 2 must STILL be running in Dispatcher and Watchdog, its broker
    // egress credential must STILL be live, and zero spurious TurnEnded emitted.
    assert!(
        s.dispatcher.is_running("s1"),
        "Turn 1 unwinding late must not remove Turn 2 from Dispatcher::turns"
    );
    assert!(
        lock(&s.dispatcher.watchdog).is_running("s1"),
        "Turn 1 unwinding late must not remove Turn 2 from Watchdog"
    );
    assert_eq!(
        s.dispatcher.broker.credentials.live_count(),
        1,
        "Turn 1 unwinding late must not revoke Turn 2's broker egress credentials"
    );
    while let Ok(ev) = s.events.try_recv() {
        assert!(
            !matches!(ev, CoreEvent::TurnEnded { .. }),
            "Turn 1 late unwind must not emit TurnEnded for Turn 2: {ev:?}"
        );
    }

    // Complete Turn 2 normally.
    s.agent
        .send(json!({
            "jsonrpc": "2.0",
            "id": p2["id"],
            "result": {"stopReason": "end_turn"}
        }))
        .await;
    assert_eq!(turn2.await.unwrap(), Ok(StopReason::EndTurn));
}
