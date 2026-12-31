//! RFC-1 Ticket L2 integration check (`it_loop_chaining`):
//! enqueues one `Audit` item, drives a scripted chain through `DocsSync` and
//! `ResearchNextBottleneck` across fresh sessions, verifies
//! `ResearchNextBottleneck` spawns at most `max_research_fanout = 1` follow-up
//! item, verifies all failure cases (invalid `StageArtifact`, duplicate
//! `session_id`, `max_stage_retries = 2` escalation, `max_queue_depth = 50`
//! refusal, pause/resume mid-turn state preservation), and prints `PASS`.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ti_core::BoxFuture;
use ti_core::clock;
use ti_core::events::{ChannelSink, CoreEvent, LoopStage};
use ti_core::loop_engine::{
    DEFAULT_MAX_QUEUE_DEPTH, DEFAULT_MAX_RESEARCH_FANOUT, DEFAULT_MAX_STAGE_RETRIES,
    FollowupProposal, LoopControlAction, LoopEngine, LoopError, LoopItemStatus, StageArtifact,
    StageContext, StageExecution, StageRunner, StepOutcome, events_file_path, queue_file_path,
    read_loop_events,
};
use ti_core::quota_governor::QuotaGovernor;

struct ChainingScriptRunner {
    seq: AtomicUsize,
    seen_contexts: Arc<Mutex<Vec<StageContext>>>,
    force_session_id: Option<String>,
    omit_proof: bool,
    followups: Vec<FollowupProposal>,
}

impl ChainingScriptRunner {
    fn normal(followups: Vec<FollowupProposal>) -> Self {
        Self {
            seq: AtomicUsize::new(1),
            seen_contexts: Arc::new(Mutex::new(Vec::new())),
            force_session_id: None,
            omit_proof: false,
            followups,
        }
    }
}

impl StageRunner for ChainingScriptRunner {
    fn run_stage<'a>(
        &'a self,
        ctx: StageContext,
    ) -> BoxFuture<'a, Result<StageExecution, LoopError>> {
        let n = self.seq.fetch_add(1, Ordering::SeqCst);
        self.seen_contexts.lock().unwrap().push(ctx.clone());
        let session_id = self
            .force_session_id
            .clone()
            .unwrap_or_else(|| format!("acp-fresh-session-{n}"));
        let omit_proof = self.omit_proof;
        let followups = if ctx.stage == LoopStage::ResearchNextBottleneck {
            self.followups.clone()
        } else {
            Vec::new()
        };
        Box::pin(async move {
            Ok(StageExecution {
                artifact: StageArtifact {
                    stage: ctx.stage,
                    session_id,
                    commit_sha: if omit_proof {
                        None
                    } else {
                        Some(format!("c0ffee{n:04}"))
                    },
                    report_path: None,
                    touched_files: vec!["crates/ti-core/src/loop_engine.rs".into()],
                    check_command: "cargo test -p ti-core loop_engine".into(),
                    exit_code: 0,
                    output_hash: format!("sha256-check-{n}"),
                    verdict: "pass".into(),
                    completed_at_ms: clock::now_millis(),
                },
                proposed_followups: followups,
                auditor_raw_verdict: (ctx.stage == LoopStage::AdversarialReAudit).then(|| {
                    serde_json::json!({
                        "verdict": "pass",
                        "diffCitations": ["crates/ti-core/src/loop_engine.rs:1-20"],
                        "findings": []
                    })
                    .to_string()
                }),
            })
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_loop_chaining() {
    let dir = tempfile::tempdir().unwrap();
    let project_root = dir.path();
    let project_id = "proj-loop-l2";

    let (sink, mut rx) = ChannelSink::new();
    let quota = Arc::new(QuotaGovernor::with_jitter(None, Arc::new(sink.clone()), 0));
    let engine = LoopEngine::new("testhost-dev", quota, Arc::new(sink));

    // 1. Enqueue one Audit item and start the loop.
    let enq = engine
        .enqueue(
            project_id,
            project_root,
            "Audit loop engine".into(),
            "Run end-to-end 7-stage chain".into(),
            LoopStage::Audit,
            "user".into(),
            10,
        )
        .unwrap();
    assert_eq!(enq.stage, LoopStage::Audit);
    engine
        .set_item_check(
            project_id,
            project_root,
            &enq.item_id,
            ti_core::loop_engine::CheckSpec {
                program: "true".into(),
                args: vec![],
                timeout_ms: 5_000,
            },
        )
        .unwrap();
    engine
        .control(project_id, project_root, LoopControlAction::Start)
        .unwrap();

    let runner = ChainingScriptRunner::normal(vec![
        FollowupProposal {
            title: "Bottleneck #1".into(),
            prompt: "Optimize hot path".into(),
            priority: 5,
        },
        FollowupProposal {
            title: "Bottleneck #2 (must be capped by max_research_fanout = 1)".into(),
            prompt: "Extra proposal".into(),
            priority: 4,
        },
        FollowupProposal {
            title: "Bottleneck #3 (must be capped by max_research_fanout = 1)".into(),
            prompt: "Extra proposal 2".into(),
            priority: 3,
        },
    ]);

    // 2. Drive Audit -> Ticket -> Build -> ChaosFuzz -> AdversarialReAudit -> DocsSync
    //    verifying pause/resume mid-chain preserves queue state.
    let stages_before_pause = [
        (LoopStage::Audit, LoopStage::Ticket),
        (LoopStage::Ticket, LoopStage::Build),
        (LoopStage::Build, LoopStage::ChaosFuzz),
    ];
    for (from, to) in stages_before_pause {
        let out = engine
            .step_once(project_id, project_root, &runner, true)
            .await
            .unwrap();
        assert!(
            matches!(out, StepOutcome::Advanced { from: f, to: t, .. } if f == from && t == to),
            "expected {from:?} -> {to:?}, got {out:?}"
        );
    }

    // Smoke: pause mid-chain preserves queue state and blocks further dispatch.
    engine
        .control(project_id, project_root, LoopControlAction::Pause)
        .unwrap();
    assert_eq!(
        engine
            .step_once(project_id, project_root, &runner, true)
            .await
            .unwrap(),
        StepOutcome::Idle
    );
    let paused_status = engine.status(Some((project_id, project_root))).unwrap();
    assert_eq!(paused_status.queue[0].stage, LoopStage::ChaosFuzz);
    assert_eq!(paused_status.queue[0].status, LoopItemStatus::Queued);

    // Resume and complete ChaosFuzz -> AdversarialReAudit -> DocsSync -> ResearchNextBottleneck.
    engine
        .control(project_id, project_root, LoopControlAction::Resume)
        .unwrap();
    let stages_after_resume = [
        (LoopStage::ChaosFuzz, LoopStage::AdversarialReAudit),
        (LoopStage::AdversarialReAudit, LoopStage::DocsSync),
        (LoopStage::DocsSync, LoopStage::ResearchNextBottleneck),
    ];
    for (from, to) in stages_after_resume {
        let out = engine
            .step_once(project_id, project_root, &runner, true)
            .await
            .unwrap();
        assert!(
            matches!(out, StepOutcome::Advanced { from: f, to: t, .. } if f == from && t == to),
            "expected {from:?} -> {to:?}, got {out:?}"
        );
    }

    // 3. Complete ResearchNextBottleneck and verify max_research_fanout = 1.
    let final_out = engine
        .step_once(project_id, project_root, &runner, true)
        .await
        .unwrap();
    let spawned = match final_out {
        StepOutcome::Completed {
            spawned_followups, ..
        } => spawned_followups,
        other => panic!("expected Completed, got {other:?}"),
    };
    assert_eq!(
        spawned.len(),
        DEFAULT_MAX_RESEARCH_FANOUT as usize,
        "ResearchNextBottleneck must spawn at most max_research_fanout = 1 follow-up"
    );

    // Verify every stage used a distinct fresh ACP session_id.
    let status = engine.status(Some((project_id, project_root))).unwrap();
    let completed_item = status.queue.iter().find(|i| i.id == enq.item_id).unwrap();
    assert_eq!(completed_item.status, LoopItemStatus::Completed);
    assert_eq!(completed_item.session_ids.len(), 7);
    let unique_sessions: HashSet<&str> = completed_item
        .session_ids
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(
        unique_sessions.len(),
        7,
        "no two stages may reuse the same ACP session_id"
    );
    let followup_item = status.queue.iter().find(|i| i.id == spawned[0]).unwrap();
    assert_eq!(followup_item.stage, LoopStage::Audit);
    assert_eq!(followup_item.source, "research_next_bottleneck");

    // Verify durable files and CoreEvent::LoopStageChanged stream.
    assert!(queue_file_path(project_root).is_file());
    assert!(events_file_path(project_root, "testhost-dev").is_file());
    assert_eq!(read_loop_events(project_root).len(), 7);
    let mut stage_events = 0usize;
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev, CoreEvent::LoopStageChanged { .. }) {
            stage_events += 1;
        }
    }
    assert_eq!(stage_events, 7);

    // 4. Failure-case guard: refuse transition without a valid StageArtifact and
    //    escalate after max_stage_retries = 2.
    let bad_dir = tempfile::tempdir().unwrap();
    let bad_proj = "proj-bad-artifact";
    engine
        .enqueue(
            bad_proj,
            bad_dir.path(),
            "Bad artifact".into(),
            "Should refuse transition".into(),
            LoopStage::Audit,
            "user".into(),
            1,
        )
        .unwrap();
    engine
        .control(bad_proj, bad_dir.path(), LoopControlAction::Start)
        .unwrap();
    let invalid_runner = ChainingScriptRunner {
        omit_proof: true,
        ..ChainingScriptRunner::normal(vec![])
    };
    for attempt in 1..=DEFAULT_MAX_STAGE_RETRIES {
        let out = engine
            .step_once(bad_proj, bad_dir.path(), &invalid_runner, false)
            .await
            .unwrap();
        if attempt < DEFAULT_MAX_STAGE_RETRIES {
            assert!(matches!(out, StepOutcome::RetryScheduled { .. }));
        } else {
            assert!(
                matches!(
                    out,
                    StepOutcome::Escalated {
                        stage: LoopStage::Audit,
                        ..
                    }
                ),
                "invalid StageArtifact must escalate after max_stage_retries = 2, got {out:?}"
            );
        }
    }

    // 5. Failure-case guard: refuse reused ACP session_id across stages.
    let dup_dir = tempfile::tempdir().unwrap();
    let dup_proj = "proj-dup-sess";
    engine
        .enqueue(
            dup_proj,
            dup_dir.path(),
            "Dup session".into(),
            "Should refuse reused session".into(),
            LoopStage::Audit,
            "user".into(),
            1,
        )
        .unwrap();
    engine
        .control(dup_proj, dup_dir.path(), LoopControlAction::Start)
        .unwrap();
    let dup_runner = ChainingScriptRunner {
        force_session_id: Some("reused-acp-session".into()),
        ..ChainingScriptRunner::normal(vec![])
    };
    assert!(matches!(
        engine
            .step_once(dup_proj, dup_dir.path(), &dup_runner, false)
            .await
            .unwrap(),
        StepOutcome::Advanced {
            to: LoopStage::Ticket,
            ..
        }
    ));
    assert!(matches!(
        engine
            .step_once(dup_proj, dup_dir.path(), &dup_runner, false)
            .await
            .unwrap(),
        StepOutcome::RetryScheduled { retries: 1, .. }
    ));
    assert!(matches!(
        engine
            .step_once(dup_proj, dup_dir.path(), &dup_runner, false)
            .await
            .unwrap(),
        StepOutcome::Escalated {
            stage: LoopStage::Ticket,
            ..
        }
    ));

    // 6. Failure-case guard: refuse queue depth > max_queue_depth (50).
    let depth_dir = tempfile::tempdir().unwrap();
    let depth_proj = "proj-depth";
    for i in 0..DEFAULT_MAX_QUEUE_DEPTH {
        engine
            .enqueue(
                depth_proj,
                depth_dir.path(),
                format!("Item {i}"),
                "Work".into(),
                LoopStage::Audit,
                "user".into(),
                1,
            )
            .unwrap();
    }
    let overflow = engine
        .enqueue(
            depth_proj,
            depth_dir.path(),
            "Item 51".into(),
            "Must fail".into(),
            LoopStage::Audit,
            "user".into(),
            1,
        )
        .unwrap_err();
    assert_eq!(overflow, LoopError::QueueFull(DEFAULT_MAX_QUEUE_DEPTH));

    println!("PASS");
}
