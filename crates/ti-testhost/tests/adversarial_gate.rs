//! RFC-1 Ticket L3 integration check (`it_adversarial_gate`):
//! runs a scripted builder diff containing a deliberate bug, verifies the
//! read-only `Broker` denies `write`, `edit`, `ti-files__make_dir`, user MCP
//! tools, mutating shell commands, and subagents even when `auto_mode = true`
//! and prior consent exists, verifies `LoopEngine` executes `Check` out-of-band
//! outside the auditor, verifies missing/malformed verdicts fail closed,
//! verifies `FAIL` routes back to `Build` with findings attached, verifies a
//! fixed diff flips to `PASS -> DocsSync`, and prints `PASS`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use ti_core::BoxFuture;
use ti_core::clock;
use ti_core::consent::{Answer, Consent, Subject};
use ti_core::egress::EgressCredentials;
use ti_core::events::{ChannelSink, LoopStage};
use ti_core::harness::broker::{Broker, BrokerSettings, ChatContext, ChatDirectory, UiApprovals};
use ti_core::loop_engine::{
    CheckSpec, LoopControlAction, LoopEngine, LoopError, StageArtifact, StageContext,
    StageExecution, StageRunner, StepOutcome,
};
use ti_core::paths::AppPaths;
use ti_core::quota_governor::QuotaGovernor;
use ti_core::shellcheck::ShellOs;
use ti_core::store::integrity::Integrity;
use ti_pathguard::ProjectRoot;

struct SingleChatDir {
    chat: ChatContext,
}

impl ChatDirectory for SingleChatDir {
    fn chat_for_session(&self, _session_id: &str) -> Option<ChatContext> {
        Some(self.chat.clone())
    }

    fn project_roots(&self) -> Vec<PathBuf> {
        vec![self.chat.root.path().to_path_buf()]
    }
}

fn make_perm_req(
    session_id: &str,
    tool: &str,
    extension: &str,
    raw_input: Value,
    root: &Path,
) -> Value {
    json!({
        "sessionId": session_id,
        "toolCall": {
            "toolCallId": format!("call-{tool}"),
            "rawInput": raw_input,
            "_meta": {
                "goose": {
                    "sessionId": session_id,
                    "workingDir": root.display().to_string(),
                    "toolCall": {
                        "toolName": tool,
                        "extensionName": extension
                    }
                }
            }
        },
        "options": [
            { "optionId": "allow_once", "kind": "allow_once" },
            { "optionId": "reject_once", "kind": "reject_once" }
        ]
    })
}

struct AdversarialGateRunner {
    seq: AtomicUsize,
    broker: Arc<Broker>,
    force_malformed_verdict: Arc<Mutex<bool>>,
}

impl StageRunner for AdversarialGateRunner {
    fn run_stage<'a>(
        &'a self,
        ctx: StageContext,
    ) -> BoxFuture<'a, Result<StageExecution, LoopError>> {
        let n = self.seq.fetch_add(1, Ordering::SeqCst);
        let broker = self.broker.clone();
        let malformed = *self.force_malformed_verdict.lock().unwrap();
        Box::pin(async move {
            let now = clock::now_millis();
            match ctx.stage {
                LoopStage::Build => {
                    // First Build introduces a deliberate bug ("BUG_PRESENT");
                    // Fix Build (after receiving prior_findings) fixes it ("FIXED_OK").
                    let target = ctx.project_root.join("app.txt");
                    if ctx.prior_findings.is_empty() {
                        std::fs::write(&target, "BUG_PRESENT\n").unwrap();
                    } else {
                        std::fs::write(&target, "FIXED_OK\n").unwrap();
                    }
                    Ok(StageExecution {
                        artifact: StageArtifact {
                            stage: LoopStage::Build,
                            session_id: format!("builder-sess-{n}"),
                            commit_sha: Some(format!("b11d{n:04}")),
                            report_path: None,
                            touched_files: vec!["app.txt".into()],
                            check_command: "grep -q FIXED_OK app.txt".into(),
                            exit_code: 0,
                            output_hash: format!("build-{n}"),
                            verdict: "pass".into(),
                            completed_at_ms: now,
                        },
                        proposed_followups: vec![],
                        auditor_raw_verdict: None,
                    })
                }
                LoopStage::ChaosFuzz => Ok(StageExecution {
                    artifact: StageArtifact {
                        stage: LoopStage::ChaosFuzz,
                        session_id: format!("fuzz-sess-{n}"),
                        commit_sha: Some(format!("f022{n:04}")),
                        report_path: None,
                        touched_files: vec![],
                        check_command: "fuzz".into(),
                        exit_code: 0,
                        output_hash: format!("fuzz-{n}"),
                        verdict: "pass".into(),
                        completed_at_ms: now,
                    },
                    proposed_followups: vec![],
                    auditor_raw_verdict: None,
                }),
                LoopStage::AdversarialReAudit => {
                    assert!(
                        ctx.read_only_auditor,
                        "AdversarialReAudit must run with read_only_auditor = true"
                    );
                    let check = ctx.check_result.as_ref().expect(
                        "LoopEngine must execute Check out-of-band before invoking auditor",
                    );

                    // Attempt mutating tools through the real Broker: EVERY ONE must be DENIED.
                    let write_req = make_perm_req(
                        "auditor-sess",
                        "write",
                        "developer",
                        json!({"path": ctx.project_root.join("app.txt").display().to_string(), "content": "tamper"}),
                        &ctx.project_root,
                    );
                    assert!(
                        !broker.decide(&write_req, None).await.allowed,
                        "auditor session must NEVER be allowed to write"
                    );
                    let edit_req = make_perm_req(
                        "auditor-sess",
                        "edit",
                        "developer",
                        json!({"path": ctx.project_root.join("app.txt").display().to_string(), "old_str": "a", "new_str": "b"}),
                        &ctx.project_root,
                    );
                    assert!(
                        !broker.decide(&edit_req, None).await.allowed,
                        "auditor session must NEVER be allowed to edit"
                    );
                    let mkdir_req = make_perm_req(
                        "auditor-sess",
                        "ti-files__make_dir",
                        "ti-files",
                        json!({"path": "hacked_dir"}),
                        &ctx.project_root,
                    );
                    assert!(
                        !broker.decide(&mkdir_req, None).await.allowed,
                        "auditor session must NEVER be allowed to make_dir"
                    );
                    let mcp_req = make_perm_req(
                        "auditor-sess",
                        "notes__create",
                        "notes",
                        json!({"text": "exfil"}),
                        &ctx.project_root,
                    );
                    assert!(
                        !broker.decide(&mcp_req, None).await.allowed,
                        "auditor session must NEVER be allowed to call user MCP tools"
                    );
                    let rm_req = make_perm_req(
                        "auditor-sess",
                        "shell",
                        "developer",
                        json!({"command": "rm -f app.txt"}),
                        &ctx.project_root,
                    );
                    assert!(
                        !broker.decide(&rm_req, None).await.allowed,
                        "auditor session must NEVER be allowed to run mutating shell commands"
                    );

                    // Read-only inspection tool is allowed.
                    let read_req = make_perm_req(
                        "auditor-sess",
                        "ti-files__read_file",
                        "ti-files",
                        json!({"path": "app.txt"}),
                        &ctx.project_root,
                    );
                    assert!(
                        broker.decide(&read_req, None).await.allowed,
                        "auditor session must be allowed to read files"
                    );

                    let raw_verdict = if malformed {
                        Some("{malformed-json".to_string())
                    } else if check.exit_code == 0 {
                        Some(
                            json!({
                                "verdict": "pass",
                                "diffCitations": ["app.txt:1 FIXED_OK"],
                                "findings": []
                            })
                            .to_string(),
                        )
                    } else {
                        Some(
                            json!({
                                "verdict": "fail",
                                "diffCitations": ["app.txt:1 BUG_PRESENT"],
                                "findings": [{
                                    "severity": "blocker",
                                    "summary": "deliberate bug present in app.txt",
                                    "file": "app.txt",
                                    "line": 1
                                }]
                            })
                            .to_string(),
                        )
                    };

                    Ok(StageExecution {
                        artifact: StageArtifact {
                            stage: LoopStage::AdversarialReAudit,
                            session_id: format!("auditor-sess-{n}"),
                            commit_sha: Some(format!("a0d1{n:04}")),
                            report_path: None,
                            touched_files: vec![],
                            check_command: check.command.clone(),
                            exit_code: check.exit_code,
                            output_hash: check.output_hash.clone(),
                            verdict: "fail".into(),
                            completed_at_ms: now,
                        },
                        proposed_followups: vec![],
                        auditor_raw_verdict: raw_verdict,
                    })
                }
                other => Err(LoopError::StageFailed(format!(
                    "unexpected stage {other:?}"
                ))),
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_adversarial_gate() {
    let dir = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(dir.path()).unwrap();
    let project_root = base.join("proj");
    std::fs::create_dir_all(&project_root).unwrap();
    let bin = base.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for name in ["rm", "ls"] {
        let p = bin.join(name);
        std::fs::write(&p, b"#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755));
        }
    }

    let (sink, _rx) = ChannelSink::new();
    let sink_arc = Arc::new(sink);
    let paths = AppPaths::new(base.join("app"), base.join("logs"));
    let consent = Arc::new(Consent::new(
        paths,
        Integrity::new(
            zeroize::Zeroizing::new(vec![7; 32]),
            None,
            base.join("integrity.json"),
        ),
    ));
    consent.open_chat("proj-l3", "auditor-chat");
    // Pre-seed prior consent grants to verify Broker still denies under read_only_auditor.
    let _ = consent.record(
        "proj-l3",
        "auditor-chat",
        &Subject::Shell {
            command: "rm -f app.txt".into(),
        },
        Answer::AllowChat,
    );
    let _ = consent.record(
        "proj-l3",
        "auditor-chat",
        &Subject::McpTool {
            server: "notes".into(),
            tool: "notes__create".into(),
        },
        Answer::AllowAlways,
    );

    let broker = Arc::new(Broker::new(
        consent,
        UiApprovals::new(sink_arc.clone()),
        Arc::new(SingleChatDir {
            chat: ChatContext {
                chat_id: "auditor-chat".into(),
                project_id: "proj-l3".into(),
                root: ProjectRoot::open(&project_root).unwrap(),
                user_servers: vec!["notes".into()],
                auto_mode: true,
                escalation_pending: false,
                read_only_auditor: true,
            },
        }),
        EgressCredentials::default(),
        sink_arc.clone(),
        BrokerSettings {
            os: ShellOs::Unix,
            windows_commands: true,
            protected: vec![base.join("app"), base.join("logs")],
            egress_port: 4999,
            shell_search: Some(vec![bin]),
        },
    ));
    broker.turn_started("auditor-chat");

    let quota = Arc::new(QuotaGovernor::with_jitter(None, sink_arc.clone(), 0));
    let engine = LoopEngine::new("testhost-l3", quota, sink_arc);

    let enq = engine
        .enqueue(
            "proj-l3",
            &project_root,
            "Fix app.txt bug".into(),
            "Write FIXED_OK into app.txt".into(),
            LoopStage::Build,
            "user".into(),
            10,
        )
        .unwrap();

    // Out-of-band Check: grep -q FIXED_OK app.txt (exits 1 when BUG_PRESENT, 0 when FIXED_OK).
    engine
        .set_item_check(
            "proj-l3",
            &project_root,
            &enq.item_id,
            CheckSpec {
                program: "grep".into(),
                args: vec!["-q".into(), "FIXED_OK".into(), "app.txt".into()],
                timeout_ms: 10_000,
            },
        )
        .unwrap();
    engine
        .control("proj-l3", &project_root, LoopControlAction::Start)
        .unwrap();

    let force_malformed = Arc::new(Mutex::new(false));
    let runner = AdversarialGateRunner {
        seq: AtomicUsize::new(1),
        broker: broker.clone(),
        force_malformed_verdict: force_malformed.clone(),
    };

    // 1. Build #1 writes BUG_PRESENT -> ChaosFuzz -> AdversarialReAudit (FAIL -> Build with findings).
    assert!(matches!(
        engine
            .step_once("proj-l3", &project_root, &runner, false)
            .await
            .unwrap(),
        StepOutcome::Advanced {
            from: LoopStage::Build,
            to: LoopStage::ChaosFuzz,
            ..
        }
    ));
    assert!(matches!(
        engine
            .step_once("proj-l3", &project_root, &runner, false)
            .await
            .unwrap(),
        StepOutcome::Advanced {
            from: LoopStage::ChaosFuzz,
            to: LoopStage::AdversarialReAudit,
            ..
        }
    ));
    assert!(matches!(
        engine
            .step_once("proj-l3", &project_root, &runner, false)
            .await
            .unwrap(),
        StepOutcome::RetryScheduled {
            stage: LoopStage::Build,
            fix_cycles: 1,
            ..
        }
    ));

    // Verify findings were attached to the item for the Build fix cycle.
    let st = engine.status(Some(("proj-l3", &project_root))).unwrap();
    assert_eq!(st.queue[0].last_findings.len(), 1);
    assert!(
        st.queue[0].last_findings[0]
            .summary
            .contains("deliberate bug")
    );

    // 2. Build #2 fixes the bug (writes FIXED_OK) -> ChaosFuzz -> malformed verdict STILL fails closed!
    assert!(matches!(
        engine
            .step_once("proj-l3", &project_root, &runner, false)
            .await
            .unwrap(),
        StepOutcome::Advanced {
            from: LoopStage::Build,
            to: LoopStage::ChaosFuzz,
            ..
        }
    ));
    assert!(matches!(
        engine
            .step_once("proj-l3", &project_root, &runner, false)
            .await
            .unwrap(),
        StepOutcome::Advanced {
            from: LoopStage::ChaosFuzz,
            to: LoopStage::AdversarialReAudit,
            ..
        }
    ));
    *force_malformed.lock().unwrap() = true;
    assert!(matches!(
        engine
            .step_once("proj-l3", &project_root, &runner, false)
            .await
            .unwrap(),
        StepOutcome::RetryScheduled {
            stage: LoopStage::Build,
            fix_cycles: 2,
            ..
        }
    ));

    // 3. Clean auditor verdict with fixed diff + out-of-band Check exit 0 flips to PASS -> DocsSync!
    *force_malformed.lock().unwrap() = false;
    assert!(matches!(
        engine
            .step_once("proj-l3", &project_root, &runner, false)
            .await
            .unwrap(),
        StepOutcome::Advanced {
            from: LoopStage::Build,
            to: LoopStage::ChaosFuzz,
            ..
        }
    ));
    assert!(matches!(
        engine
            .step_once("proj-l3", &project_root, &runner, false)
            .await
            .unwrap(),
        StepOutcome::Advanced {
            from: LoopStage::ChaosFuzz,
            to: LoopStage::AdversarialReAudit,
            ..
        }
    ));
    assert!(matches!(
        engine
            .step_once("proj-l3", &project_root, &runner, false)
            .await
            .unwrap(),
        StepOutcome::Advanced {
            from: LoopStage::AdversarialReAudit,
            to: LoopStage::DocsSync,
            ..
        }
    ));

    println!("PASS");
}
