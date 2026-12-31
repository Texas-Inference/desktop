//! Spec 9 mapping. UT-05 adds the frames recorded from the real `ti-agent`
//! in step 6. These use the same JSON shapes as Goose c546eaa with the
//! patches (`_meta.goose.toolCall`, `_meta.toolNotification`, `_meta.ti`).

use super::*;
use serde_json::json;

fn note(session: &str, update: Value) -> Value {
    json!({"sessionId": session, "update": update})
}

fn mapper() -> Mapper {
    let mut m = Mapper::new();
    m.register("s1", "chat-1");
    m
}

fn core(events: &[AcpEvent]) -> Vec<&CoreEvent> {
    events
        .iter()
        .filter_map(|e| match e {
            AcpEvent::Core(c) => Some(c),
            _ => None,
        })
        .collect()
}

fn tool_call(id: &str, tool: &str, ext: &str, raw: Value) -> Value {
    json!({
        "sessionUpdate": "tool_call",
        "toolCallId": id,
        "title": "ignored title",
        "rawInput": raw,
        "_meta": {"goose": {"toolCall": {"toolName": tool, "extensionName": ext}}}
    })
}

#[test]
fn message_chunks_stream_and_store_once_at_message_end() {
    let mut m = mapper();
    let a = m.on_notification(&note(
        "s1",
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Hel"}}),
    ));
    let b = m.on_notification(&note(
        "s1",
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "lo"}}),
    ));
    let (
        CoreEvent::AssistantDelta {
            message_id: id_a,
            text: t_a,
            ..
        },
        CoreEvent::AssistantDelta {
            message_id: id_b, ..
        },
    ) = (core(&a)[0], core(&b)[0])
    else {
        panic!("{a:?} {b:?}");
    };
    assert_eq!(id_a, id_b);
    assert_eq!(t_a, "Hel");
    // A tool call ends the message.
    let c = m.on_notification(&note(
        "s1",
        tool_call("c1", "write", "developer", json!({"path": "a.md"})),
    ));
    assert!(matches!(core(&c)[0], CoreEvent::AssistantMessage { text, .. } if text == "Hello"));
    assert!(matches!(core(&c)[1], CoreEvent::ToolCall { .. }));
    // The turn end closes the next message too.
    m.on_notification(&note("s1", json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Done"}})));
    m.on_notification(&note(
        "s1",
        json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "hmm"}}),
    ));
    let end = m.on_turn_end("s1", stop_reason("end_turn"));
    assert!(
        matches!(&end[0], AcpEvent::Core(CoreEvent::AssistantMessage { text, .. }) if text == "Done")
    );
    assert!(matches!(&end[1], AcpEvent::Thought { text, .. } if text == "hmm"));
    assert!(matches!(
        &end[2],
        AcpEvent::Core(CoreEvent::TurnEnded {
            stop_reason: StopReason::EndTurn,
            ..
        })
    ));
}

#[test]
fn tool_call_uses_meta_identity_and_category_never_the_title() {
    let mut m = mapper();
    let events = m.on_notification(&note(
        "s1",
        tool_call(
            "c1",
            "ti-files__make_dir",
            "ti-files",
            json!({"path": "docs"}),
        ),
    ));
    match core(&events)[0] {
        CoreEvent::ToolCall { call, .. } => {
            assert_eq!(call.tool, "ti-files__make_dir");
            assert_eq!(call.extension, "ti-files");
            assert_eq!(call.category, ToolCategory::File);
            assert_eq!(call.session_id, "s1");
            assert_eq!(call.args, json!({"path": "docs"}));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        m.known_tools().get(&("s1".into(), "c1".into())),
        Some(&("ti-files__make_dir".to_string(), "ti-files".to_string()))
    );
}

#[test]
fn categories_match_spec_9_1() {
    for (tool, ext, category) in [
        ("load_skill", "skills", ToolCategory::Skill),
        ("load", "summon", ToolCategory::Skill),
        ("write", "developer", ToolCategory::File),
        ("edit", "developer", ToolCategory::File),
        ("ti-files__make_dir", "ti-files", ToolCategory::File),
        ("tree", "developer", ToolCategory::Read),
        ("analyze", "analyze", ToolCategory::Read),
        ("read_image", "developer", ToolCategory::Read),
        ("ti-files__read_file", "ti-files", ToolCategory::Read),
        ("ti-files__list_files", "ti-files", ToolCategory::Read),
        ("ti-files__search_files", "ti-files", ToolCategory::Read),
        ("shell", "developer", ToolCategory::Command),
        ("delegate", "summon", ToolCategory::Subagent),
        ("todo__todo_write", "todo", ToolCategory::Tasks),
        ("notes__search", "notes", ToolCategory::Mcp),
        ("mystery", "x", ToolCategory::Other),
    ] {
        assert_eq!(classify(tool, ext), category, "{tool}");
    }
}

#[test]
fn todo_write_becomes_tasks() {
    let mut m = mapper();
    let events = m.on_notification(&note(
        "s1",
        tool_call(
            "c1",
            "todo__todo_write",
            "todo",
            json!({"content": "- [x] plan\n- [ ] build\n  - [>] sub\nnote line"}),
        ),
    ));
    match core(&events)[1] {
        CoreEvent::TasksUpdated { tasks, .. } => {
            let states: Vec<_> = tasks.iter().map(|t| (t.state, t.depth)).collect();
            assert_eq!(
                states,
                [
                    (TaskState::Done, 0),
                    (TaskState::Pending, 0),
                    (TaskState::InProgress, 1),
                    (TaskState::Note, 0)
                ]
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn task_parser_states_nesting_notes_and_empty() {
    assert!(parse_tasks("").is_empty());
    let tasks = parse_tasks("- [ ] a\n- [X] b\n- [-] c\n- [~] d\n\t- [>] e\n* [x] f\nplain");
    let states: Vec<_> = tasks.iter().map(|t| t.state).collect();
    assert_eq!(
        states,
        [
            TaskState::Pending,
            TaskState::Done,
            TaskState::InProgress,
            TaskState::InProgress,
            TaskState::InProgress,
            TaskState::Done,
            TaskState::Note
        ]
    );
    assert_eq!(tasks[4].depth, 1);
    assert_eq!(tasks[0].text, "a");
    assert_eq!(tasks[6].text, "plain");
}

#[test]
fn live_output_is_stripped_and_capped() {
    let mut m = mapper();
    let live = |output: &str| {
        note(
            "s1",
            json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "c1",
                "status": "in_progress",
                "_meta": {"toolNotification": {"type": "live_output", "params": {"sequence": 1, "chunks": [{"stream": "stderr", "output": output}]}}}
            }),
        )
    };
    let events = m.on_notification(&live("\u{1b}[31mred\u{1b}[0m \u{1b}]0;title\u{7}ok"));
    match core(&events)[0] {
        CoreEvent::ToolUpdate {
            live_chunk: Some(chunk),
            status,
            ..
        } => {
            assert_eq!(chunk.text, "red ok");
            assert_eq!(chunk.stream, OutputStream::Stderr);
            assert_eq!(*status, ToolStatus::InProgress);
        }
        other => panic!("{other:?}"),
    }
    let big = "x".repeat(LIVE_OUTPUT_CAP);
    let total: usize = [
        m.on_notification(&live(&big)),
        m.on_notification(&live("more")),
    ]
    .iter()
    .flat_map(|events| core(events).into_iter().cloned().collect::<Vec<_>>())
    .filter_map(|e| match e {
        CoreEvent::ToolUpdate {
            live_chunk: Some(c),
            ..
        } => Some(c.text.len()),
        _ => None,
    })
    .sum();
    assert_eq!(total + "red ok".len(), LIVE_OUTPUT_CAP);
}

#[test]
fn ti_pid_is_tracked_once() {
    let mut m = mapper();
    let update = note(
        "s1",
        json!({"sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "in_progress", "_meta": {"ti": {"pid": 41, "pgid": 40}}}),
    );
    let events = m.on_notification(&update);
    assert!(events.iter().any(|e| matches!(
        e,
        AcpEvent::ShellProcess {
            pid: 41,
            pgid: Some(40),
            ..
        }
    )));
    assert!(
        core(&events)
            .iter()
            .any(|e| matches!(e, CoreEvent::ToolUpdate { pid: Some(41), .. }))
    );
    assert!(m.on_notification(&update).is_empty());
}

#[test]
fn completed_update_has_result_locations_and_subagent() {
    let mut m = mapper();
    m.on_notification(&note(
        "s1",
        tool_call("d1", "delegate", "summon", json!({"instructions": "x"})),
    ));
    let events = m.on_notification(&note(
        "s1",
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "d1",
            "status": "completed",
            "content": [{"type": "content", "content": {"type": "text", "text": "done"}}],
            "locations": [{"path": "/p/docs/plan.md"}],
            "_meta": {"goose": {"subagentSessionId": "sub-1"}}
        }),
    ));
    match core(&events)[0] {
        CoreEvent::ToolUpdate {
            status,
            result: Some(result),
            locations: Some(locations),
            subagent_session_id,
            ..
        } => {
            assert_eq!(*status, ToolStatus::Completed);
            assert_eq!(result.text, "done");
            assert_eq!(locations[0].path, "/p/docs/plan.md");
            assert_eq!(subagent_session_id.as_deref(), Some("sub-1"));
        }
        other => panic!("{other:?}"),
    }
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AcpEvent::ToolFinished { failed: false, .. }))
    );
    assert_eq!(m.chat_of("sub-1").as_deref(), Some("chat-1"));
}

#[test]
fn subagent_requests_attribute_by_session_id_with_two_parallel_delegates() {
    let mut m = mapper();
    for (call, sub) in [("d1", "sub-a"), ("d2", "sub-b")] {
        m.on_notification(&note(
            "s1",
            tool_call(call, "delegate", "summon", json!({"instructions": call})),
        ));
        let _ = sub;
    }
    // Before any subagent id is known, requests are held as "starting".
    assert_eq!(m.attribute_subagent("sub-a", "s1"), Ok(None));
    assert_eq!(m.chat_of("sub-a").as_deref(), Some("chat-1"));
    assert_eq!(m.root_of("sub-a"), "s1");
    for (call, sub) in [("d2", "sub-b"), ("d1", "sub-a")] {
        m.on_notification(&note(
            "s1",
            json!({
                "sessionUpdate": "tool_call_update", "toolCallId": call, "status": "completed",
                "_meta": {"goose": {"subagentSessionId": sub}}
            }),
        ));
    }
    // Each subagent lands on its own delegate, not the most recent one.
    assert_eq!(
        m.attribute_subagent("sub-a", "s1"),
        Ok(Some("d1".to_string()))
    );
    assert_eq!(
        m.attribute_subagent("sub-b", "s1"),
        Ok(Some("d2".to_string()))
    );
    let events = m.on_notification(&note(
        "sub-a",
        tool_call("x1", "analyze", "analyze", json!({"path": "."})),
    ));
    match core(&events)[0] {
        CoreEvent::ToolCall { call, chat_id } => {
            assert_eq!(chat_id, "chat-1");
            assert_eq!(call.parent_id.as_deref(), Some("d1"));
            assert_eq!(call.session_id, "sub-a");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn replay_is_suppressed_and_other_updates_map() {
    let mut m = mapper();
    m.set_replaying("s1", true);
    assert!(m.on_notification(&note("s1", json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "old"}}))).is_empty());
    assert!(
        m.on_notification(&note(
            "s1",
            tool_call("old", "write", "developer", json!({}))
        ))
        .is_empty()
    );
    m.set_replaying("s1", false);
    assert!(
        m.on_turn_end("s1", StopReason::EndTurn)
            .iter()
            .all(|e| !matches!(e, AcpEvent::Core(CoreEvent::AssistantMessage { .. })))
    );
    let usage = m.on_notification(&note(
        "s1",
        json!({"sessionUpdate": "usage_update", "used": 10, "size": 100}),
    ));
    assert!(matches!(
        core(&usage)[0],
        CoreEvent::Usage {
            used: 10,
            size: 100,
            ..
        }
    ));
    let info = m.on_notification(&note("s1", json!({"sessionUpdate": "session_info_update", "title": "Plan", "_meta": {"goose": {"activeRunId": null}}})));
    assert!(info.contains(&AcpEvent::Title {
        chat_id: "chat-1".into(),
        title: "Plan".into()
    }));
    assert!(info.contains(&AcpEvent::Running {
        chat_id: "chat-1".into(),
        running: false
    }));
    let plan = m.on_notification(&note("s1", json!({"sessionUpdate": "plan", "entries": [{"content": "a", "status": "completed", "priority": "high"}]})));
    assert!(
        matches!(core(&plan)[0], CoreEvent::TasksUpdated { tasks, .. } if tasks[0].state == TaskState::Done)
    );
    for ignored in [
        "user_message_chunk",
        "available_commands_update",
        "current_mode_update",
    ] {
        assert!(
            m.on_notification(&note("s1", json!({"sessionUpdate": ignored})))
                .is_empty()
        );
    }
    // An unknown session maps to nothing.
    assert!(
        m.on_notification(&note(
            "nobody",
            json!({"sessionUpdate": "usage_update", "used": 1, "size": 2})
        ))
        .is_empty()
    );
}

#[test]
fn stop_reasons() {
    assert_eq!(stop_reason("max_tokens"), StopReason::MaxTokens);
    assert_eq!(
        stop_reason("max_turn_requests"),
        StopReason::MaxTurnRequests
    );
    assert_eq!(stop_reason("refusal"), StopReason::Refusal);
    assert_eq!(stop_reason("cancelled"), StopReason::Cancelled);
    assert_eq!(stop_reason("end_turn"), StopReason::EndTurn);
}

#[test]
fn subagent_session_must_come_from_this_chats_delegate() {
    let mut m = mapper();
    m.register("s2", "chat-2");
    // No delegate running: a new session id is not taken as a subagent.
    assert_eq!(m.attribute_subagent("sub-x", "s1"), Err(()));
    // Another chat's main session is never a subagent of this one.
    m.on_notification(&note(
        "s1",
        tool_call("d1", "delegate", "summon", json!({"instructions": "x"})),
    ));
    assert_eq!(m.attribute_subagent("s2", "s1"), Err(()));
    assert_eq!(m.chat_of("s2").as_deref(), Some("chat-2"));
    // With one delegate running, a new subagent is its (the card it nests
    // under is known at once). A session already owned by another parent
    // stays there.
    assert_eq!(m.attribute_subagent("sub-a", "s1"), Ok(Some("d1".into())));
    m.register("s3", "chat-3");
    m.on_notification(&note(
        "s3",
        tool_call("d9", "delegate", "summon", json!({"instructions": "x"})),
    ));
    assert_eq!(m.attribute_subagent("sub-a", "s3"), Err(()));
    // A completed non-delegate call cannot name a subagent session.
    m.on_notification(&note(
        "s1",
        tool_call("w1", "write", "developer", json!({})),
    ));
    m.on_notification(&note(
        "s1",
        json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "w1", "status": "completed",
            "_meta": {"goose": {"subagentSessionId": "s2"}}
        }),
    ));
    assert_eq!(m.chat_of("s2").as_deref(), Some("chat-2"));
    assert_eq!(m.root_of("s2"), "s2");
}

#[test]
fn a_subagent_permission_request_becomes_a_nested_tool_call_once() {
    let mut m = mapper();
    m.on_notification(&note(
        "s1",
        tool_call(
            "d1",
            "delegate",
            "summon",
            json!({"instructions": "Role: Spec Writer\nx"}),
        ),
    ));
    assert_eq!(m.attribute_subagent("sub-1", "s1"), Ok(Some("d1".into())));
    let request = json!({
        "sessionId": "s1",
        "toolCall": {
            "toolCallId": "uuid-1",
            "rawInput": {"path": "/p/docs"},
            "_meta": {"goose": {"toolCall": {"toolName": "analyze", "extensionName": "analyze"}, "sessionId": "sub-1", "workingDir": "/p"}}
        }
    });
    let Some(AcpEvent::Core(CoreEvent::ToolCall { call, .. })) = m.subagent_call(&request) else {
        panic!("no synthesized call");
    };
    assert_eq!(call.parent_id.as_deref(), Some("d1"));
    assert_eq!(call.session_id, "sub-1");
    assert_eq!(call.working_dir.as_deref(), Some("/p"));
    assert!(m.subagent_call(&request).is_none(), "once");
    // The delegate's result closes the subagent's calls.
    let out = m.on_notification(&note(
        "s1",
        json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "d1", "status": "completed",
            "_meta": {"goose": {"subagentSessionId": "sub-1"}}
        }),
    ));
    assert!(out.iter().any(|e| matches!(e, AcpEvent::Core(CoreEvent::ToolUpdate { tool_call_id, .. }) if tool_call_id == "uuid-1")));
}

#[test]
fn in_progress_update_extracts_subagent_session_id_for_parallel_delegates() {
    let mut m = mapper();
    for call in ["d1", "d2"] {
        m.on_notification(&note(
            "s1",
            tool_call(call, "delegate", "summon", json!({"instructions": call})),
        ));
    }
    // Before subagentSessionId arrives, parallel subagents have no delegate id yet.
    assert_eq!(m.attribute_subagent("sub-a", "s1"), Ok(None));
    assert_eq!(m.attribute_subagent("sub-b", "s1"), Ok(None));

    // An in_progress tool_call_update carrying _meta.goose.subagentSessionId
    // immediately binds sub-a to d1 and emits subagent_session_id to the UI.
    let events = m.on_notification(&note(
        "s1",
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "d1",
            "status": "in_progress",
            "_meta": {"goose": {"subagentSessionId": "sub-a"}}
        }),
    ));
    assert!(core(&events).iter().any(|e| matches!(
        e,
        CoreEvent::ToolUpdate {
            tool_call_id,
            status: ToolStatus::InProgress,
            subagent_session_id: Some(sub),
            ..
        } if tool_call_id == "d1" && sub == "sub-a"
    )));
    assert_eq!(m.attribute_subagent("sub-a", "s1"), Ok(Some("d1".into())));
    // Subsequent calls from sub-a land directly under d1 before d1 finishes.
    let req = json!({
        "sessionId": "s1",
        "toolCall": {
            "toolCallId": "sub-a-call",
            "rawInput": {"path": "a.md"},
            "_meta": {"goose": {"toolCall": {"toolName": "write", "extensionName": "developer"}, "sessionId": "sub-a"}}
        }
    });
    let Some(AcpEvent::Core(CoreEvent::ToolCall { call, .. })) = m.subagent_call(&req) else {
        panic!("expected synthesized tool call");
    };
    assert_eq!(call.parent_id.as_deref(), Some("d1"));
}

#[test]
fn nested_delegate_registers_pending_and_closes_synthesized_calls_on_failure_and_turn_end() {
    let mut m = mapper();
    // Main session delegates d1 -> sub-1.
    m.on_notification(&note(
        "s1",
        tool_call("d1", "delegate", "summon", json!({"instructions": "lead"})),
    ));
    assert_eq!(m.attribute_subagent("sub-1", "s1"), Ok(Some("d1".into())));

    // sub-1 delegates d2 via permission request: subagent_call must register
    // d2 in pending_delegates["sub-1"].
    let nested_delegate_req = json!({
        "sessionId": "s1",
        "toolCall": {
            "toolCallId": "d2",
            "rawInput": {"instructions": "nested"},
            "_meta": {"goose": {
                "toolCall": {"toolName": "delegate", "extensionName": "summon"},
                "sessionId": "sub-1",
                "parentSessionId": "s1"
            }}
        }
    });
    let Some(AcpEvent::Core(CoreEvent::ToolCall { call: d2_call, .. })) =
        m.subagent_call(&nested_delegate_req)
    else {
        panic!("expected synthesized nested delegate call");
    };
    assert_eq!(d2_call.parent_id.as_deref(), Some("d1"));
    assert_eq!(d2_call.tool, "delegate");

    // sub-2 asks under sub-1 and lands directly under d2.
    assert_eq!(
        m.attribute_subagent("sub-2", "sub-1"),
        Ok(Some("d2".into()))
    );
    let leaf_req = json!({
        "sessionId": "s1",
        "toolCall": {
            "toolCallId": "leaf-1",
            "rawInput": {"command": "ls"},
            "_meta": {"goose": {
                "toolCall": {"toolName": "shell", "extensionName": "developer"},
                "sessionId": "sub-2",
                "parentSessionId": "sub-1"
            }}
        }
    });
    let Some(AcpEvent::Core(CoreEvent::ToolCall { call: leaf, .. })) = m.subagent_call(&leaf_req)
    else {
        panic!("expected synthesized leaf call");
    };
    assert_eq!(leaf.parent_id.as_deref(), Some("d2"));
    assert_eq!(leaf.session_id, "sub-2");

    // Failing d1 (even without subagentSessionId on the failure frame) closes
    // both d2 (on sub-1) and leaf-1 (on nested sub-2) as Failed.
    let failed_out = m.on_notification(&note(
        "s1",
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "d1",
            "status": "failed",
            "content": [{"type": "content", "content": {"type": "text", "text": "boom"}}]
        }),
    ));
    for expected in ["d2", "leaf-1"] {
        assert!(
            core(&failed_out).iter().any(|e| matches!(
                e,
                CoreEvent::ToolUpdate {
                    tool_call_id,
                    status: ToolStatus::Failed,
                    ..
                } if tool_call_id == expected
            )),
            "expected {expected} to close as Failed: {failed_out:?}"
        );
    }

    // Open synthesized calls also close on turn end (e.g., Cancelled/Stalled).
    m.on_notification(&note(
        "s1",
        tool_call("d3", "delegate", "summon", json!({"instructions": "run"})),
    ));
    assert_eq!(m.attribute_subagent("sub-3", "s1"), Ok(Some("d3".into())));
    let open_req = json!({
        "sessionId": "s1",
        "toolCall": {
            "toolCallId": "open-call",
            "rawInput": {"command": "sleep 60"},
            "_meta": {"goose": {
                "toolCall": {"toolName": "shell", "extensionName": "developer"},
                "sessionId": "sub-3"
            }}
        }
    });
    assert!(m.subagent_call(&open_req).is_some());
    let turn_end = m.on_turn_end("s1", StopReason::Cancelled);
    assert!(core(&turn_end).iter().any(|e| matches!(
        e,
        CoreEvent::ToolUpdate {
            tool_call_id,
            status: ToolStatus::Failed,
            ..
        } if tool_call_id == "open-call"
    )));
}

#[test]
fn forget_cleans_all_session_and_subagent_maps() {
    let mut m = mapper();
    m.set_cwd("s1", "/proj-1");
    m.register("s-keep", "chat-keep");
    m.set_cwd("s-keep", "/proj-keep");

    m.on_notification(&note(
        "s1",
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hi"}}),
    ));
    m.on_notification(&note(
        "s1",
        json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "hmm"}}),
    ));
    m.on_notification(&note(
        "s1",
        tool_call("d1", "delegate", "summon", json!({"instructions": "x"})),
    ));
    m.on_notification(&note(
        "s1",
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "d1",
            "status": "in_progress",
            "_meta": {"ti": {"pid": 99}}
        }),
    ));
    m.on_notification(&note(
        "s1",
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "d1",
            "status": "in_progress",
            "_meta": {"toolNotification": {"type": "live_output", "params": {"chunks": [{"stream": "stdout", "output": "abc"}]}}}
        }),
    ));
    assert_eq!(m.attribute_subagent("sub-1", "s1"), Ok(Some("d1".into())));
    let nested_req = json!({
        "sessionId": "s1",
        "toolCall": {
            "toolCallId": "d2",
            "rawInput": {"instructions": "y"},
            "_meta": {"goose": {"toolCall": {"toolName": "delegate", "extensionName": "summon"}, "sessionId": "sub-1"}}
        }
    });
    assert!(m.subagent_call(&nested_req).is_some());
    assert_eq!(
        m.attribute_subagent("sub-2", "sub-1"),
        Ok(Some("d2".into()))
    );

    m.forget("s1");

    assert!(m.chat_of("s1").is_none());
    assert!(m.chat_of("sub-1").is_none());
    assert!(m.chat_of("sub-2").is_none());
    assert!(m.cwd_of("s1").is_none());
    assert!(!m.is_known_session("s1"));
    assert!(!m.is_known_session("sub-1"));
    assert!(!m.is_known_session("sub-2"));
    assert!(
        m.known_tools()
            .keys()
            .all(|(s, _)| s != "s1" && s != "sub-1" && s != "sub-2")
    );
    assert!(m.subagent_parents.is_empty());
    assert!(m.delegate_of_subagent.is_empty());
    assert!(m.messages.is_empty());
    assert!(m.thoughts.is_empty());
    assert!(m.pending_delegates.is_empty());
    assert!(m.synthesized.is_empty());
    assert!(m.live_bytes.is_empty());
    assert!(m.pids_seen.is_empty());
    // Unrelated session stays intact.
    assert_eq!(m.chat_of("s-keep").as_deref(), Some("chat-keep"));
    assert_eq!(m.cwd_of("s-keep").as_deref(), Some("/proj-keep"));
}

#[test]
fn subagent_cycle_updates_are_rejected_and_chat_of_is_cycle_safe() {
    let mut m = mapper();
    m.on_notification(&note(
        "s1",
        tool_call("d1", "delegate", "summon", json!({"instructions": "a"})),
    ));
    assert_eq!(m.attribute_subagent("sub-1", "s1"), Ok(Some("d1".into())));

    // Nested delegate d2 on sub-1 -> sub-2.
    let d2_req = json!({
        "sessionId": "s1",
        "toolCall": {
            "toolCallId": "d2",
            "rawInput": {"instructions": "b"},
            "_meta": {"goose": {
                "toolCall": {"toolName": "delegate", "extensionName": "summon"},
                "sessionId": "sub-1",
                "parentSessionId": "s1"
            }}
        }
    });
    assert!(m.subagent_call(&d2_req).is_some());
    assert_eq!(
        m.attribute_subagent("sub-2", "sub-1"),
        Ok(Some("d2".into()))
    );

    // Self-loop: sub-1's delegate d2 tries to name sub-1 as its own subagent.
    let self_loop = m.on_notification(&note(
        "s1",
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "d2",
            "status": "in_progress",
            "_meta": {"goose": {"parentSessionId": "sub-1", "subagentSessionId": "sub-1"}}
        }),
    ));
    assert!(core(&self_loop).iter().any(|e| matches!(
        e,
        CoreEvent::ToolUpdate {
            tool_call_id,
            subagent_session_id: None,
            ..
        } if tool_call_id == "d2"
    )));
    assert_eq!(
        m.subagent_parents.get("sub-1").map(String::as_str),
        Some("s1")
    );

    // 2-cycle: sub-2 starts delegate d3 and tries to name its ancestor sub-1.
    let d3_req = json!({
        "sessionId": "s1",
        "toolCall": {
            "toolCallId": "d3",
            "rawInput": {"instructions": "c"},
            "_meta": {"goose": {
                "toolCall": {"toolName": "delegate", "extensionName": "summon"},
                "sessionId": "sub-2",
                "parentSessionId": "sub-1"
            }}
        }
    });
    assert!(m.subagent_call(&d3_req).is_some());
    let two_cycle = m.on_notification(&note(
        "s1",
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "d3",
            "status": "in_progress",
            "_meta": {"goose": {"parentSessionId": "sub-2", "subagentSessionId": "sub-1"}}
        }),
    ));
    assert!(core(&two_cycle).iter().any(|e| matches!(
        e,
        CoreEvent::ToolUpdate {
            tool_call_id,
            subagent_session_id: None,
            ..
        } if tool_call_id == "d3"
    )));
    assert_eq!(
        m.subagent_parents.get("sub-1").map(String::as_str),
        Some("s1")
    );
    assert_eq!(m.chat_of("sub-2").as_deref(), Some("chat-1"));
    assert_eq!(m.root_of("sub-2"), "s1");

    // Even if a cycle is injected directly into subagent_parents, chat_of and
    // root_of terminate cleanly without stack overflow.
    m.subagent_parents.insert("cyc-a".into(), "cyc-b".into());
    m.subagent_parents.insert("cyc-b".into(), "cyc-a".into());
    assert_eq!(m.chat_of("cyc-a"), None);
    assert!(!m.root_of("cyc-a").is_empty());
}

#[test]
fn nested_subagent_accepts_repeated_requests_with_root_parent_only() {
    let mut m = mapper();
    m.register("s-other", "chat-other");
    m.on_notification(&note(
        "s1",
        tool_call("d1", "delegate", "summon", json!({"instructions": "outer"})),
    ));
    assert_eq!(m.attribute_subagent("sub-1", "s1"), Ok(Some("d1".into())));

    let d2_req = json!({
        "sessionId": "s1",
        "toolCall": {
            "toolCallId": "d2",
            "rawInput": {"instructions": "inner"},
            "_meta": {"goose": {
                "toolCall": {"toolName": "delegate", "extensionName": "summon"},
                "sessionId": "sub-1"
            }}
        }
    });
    assert!(m.subagent_call(&d2_req).is_some());

    // First and second permission requests from nested sub-2 omit parentSessionId
    // (so parent defaults to root "s1"). Both must succeed and map to d2.
    assert_eq!(m.attribute_subagent("sub-2", "s1"), Ok(Some("d2".into())));
    assert_eq!(m.attribute_subagent("sub-2", "s1"), Ok(Some("d2".into())));
    // Another chat's session is still refused.
    assert_eq!(m.attribute_subagent("sub-2", "s-other"), Err(()));
}

#[test]
fn on_turn_end_prunes_descendant_subagents_and_stale_pending_delegates() {
    let mut m = mapper();
    m.on_notification(&note(
        "s1",
        tool_call("d1", "delegate", "summon", json!({"instructions": "outer"})),
    ));
    assert_eq!(m.attribute_subagent("sub-1", "s1"), Ok(Some("d1".into())));
    let d2_req = json!({
        "sessionId": "s1",
        "toolCall": {
            "toolCallId": "d2",
            "rawInput": {"instructions": "inner"},
            "_meta": {"goose": {
                "toolCall": {"toolName": "delegate", "extensionName": "summon"},
                "sessionId": "sub-1"
            }}
        }
    });
    assert!(m.subagent_call(&d2_req).is_some());
    assert_eq!(
        m.attribute_subagent("sub-2", "sub-1"),
        Ok(Some("d2".into()))
    );

    let _ = m.on_turn_end("s1", StopReason::EndTurn);

    // Main session remains registered for subsequent turns.
    assert_eq!(m.chat_of("s1").as_deref(), Some("chat-1"));
    // Descendant subagents and stale pending_delegates are pruned.
    assert!(m.subagent_parents.is_empty());
    assert!(m.delegate_of_subagent.is_empty());
    assert!(m.pending_delegates.is_empty());
    assert!(m.synthesized.is_empty());
    assert!(
        m.known_tools()
            .keys()
            .all(|(s, _)| s != "sub-1" && s != "sub-2")
    );
}
