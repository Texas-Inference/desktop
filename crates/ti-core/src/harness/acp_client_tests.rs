//! The ACP client against a scripted agent speaking raw JSON-RPC lines.

use super::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub struct FakeAgent {
    reader: tokio::io::Lines<BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>>,
    writer: tokio::io::WriteHalf<tokio::io::DuplexStream>,
}

impl FakeAgent {
    pub async fn next(&mut self) -> Value {
        let line =
            tokio::time::timeout(std::time::Duration::from_secs(10), self.reader.next_line())
                .await
                .expect("client message in time")
                .unwrap()
                .expect("a line");
        serde_json::from_str(&line).unwrap()
    }

    pub async fn send(&mut self, value: Value) {
        let mut line = value.to_string();
        line.push('\n');
        self.writer.write_all(line.as_bytes()).await.unwrap();
    }
}

pub async fn pair() -> (AcpClient, mpsc::UnboundedReceiver<Inbound>, FakeAgent) {
    let (client_side, agent_side) = tokio::io::duplex(1 << 20);
    let (client_read, client_write) = tokio::io::split(client_side);
    let (agent_read, agent_write) = tokio::io::split(agent_side);
    let (client, rx) = AcpClient::connect(client_write, client_read).await.unwrap();
    let agent = FakeAgent {
        reader: BufReader::new(agent_read).lines(),
        writer: agent_write,
    };
    (client, rx, agent)
}

#[tokio::test]
async fn initialize_sends_the_spec_capabilities() {
    let (client, _rx, mut agent) = pair().await;
    let call = tokio::spawn(async move { client.initialize("0.1.0").await });
    let request = agent.next().await;
    assert_eq!(request["method"], "initialize");
    assert_eq!(request["params"]["protocolVersion"], 1);
    let caps = &request["params"]["clientCapabilities"];
    assert_eq!(
        caps["fs"],
        json!({"readTextFile": false, "writeTextFile": false})
    );
    assert_eq!(caps["terminal"], false);
    assert_eq!(
        request["params"]["clientInfo"]["name"],
        "texas-inference-desktop"
    );
    assert_eq!(request["params"]["clientInfo"]["version"], "0.1.0");
    agent
        .send(json!({"jsonrpc": "2.0", "id": request["id"], "result": {"protocolVersion": 1, "agentCapabilities": {}}}))
        .await;
    assert_eq!(call.await.unwrap(), Ok(1));
}

#[tokio::test]
async fn sessions_set_mode_prompt_and_cancel() {
    let (client, _rx, mut agent) = pair().await;
    let c = client.clone();
    let call = tokio::spawn(async move {
        let started = c.new_session(Path::new("/proj"), vec![json!({"name": "ti-files", "command": "/x/ti-mcp-files", "args": ["--root", "/proj"], "env": []})]).await?;
        c.set_mode_approve(&started.session_id).await?;
        let stop = c.prompt(&started.session_id, "hi").await?;
        Ok::<_, AcpError>((started, stop))
    });
    let new = agent.next().await;
    assert_eq!(new["method"], "session/new");
    assert_eq!(new["params"]["cwd"], "/proj");
    assert_eq!(new["params"]["mcpServers"][0]["name"], "ti-files");
    agent
        .send(json!({"jsonrpc": "2.0", "id": new["id"], "result": {"sessionId": "s1", "modes": {"currentModeId": "approve", "availableModes": [{"id": "approve", "name": "Approve"}]}}}))
        .await;
    let mode = agent.next().await;
    assert_eq!(mode["method"], "session/set_mode");
    assert_eq!(
        mode["params"],
        json!({"sessionId": "s1", "modeId": "approve"})
    );
    agent
        .send(json!({"jsonrpc": "2.0", "id": mode["id"], "result": {}}))
        .await;
    let prompt = agent.next().await;
    assert_eq!(prompt["method"], "session/prompt");
    assert_eq!(prompt["params"]["prompt"][0]["text"], "hi");
    agent
        .send(json!({"jsonrpc": "2.0", "id": prompt["id"], "result": {"stopReason": "max_tokens"}}))
        .await;
    let (started, stop) = call.await.unwrap().unwrap();
    assert_eq!(started.session_id, "s1");
    assert_eq!(started.current_mode.as_deref(), Some("approve"));
    assert_eq!(stop, "max_tokens");
    client.cancel("s1").unwrap();
    let cancel = agent.next().await;
    assert_eq!(cancel["method"], "session/cancel");
    assert!(cancel.get("id").is_none());
}

#[tokio::test]
async fn notifications_and_permission_requests_arrive_in_order_and_answer_later() {
    let (_client, mut rx, mut agent) = pair().await;
    agent
        .send(json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s1", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hi"}}}}))
        .await;
    for id in [7, 8] {
        agent
            .send(json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission", "params": {
                "sessionId": "s1",
                "toolCall": {"toolCallId": format!("c{id}"), "_meta": {"goose": {"toolCall": {"toolName": "shell", "extensionName": "developer"}}}},
                "options": [
                    {"optionId": "allow_once", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "reject_once", "name": "Deny", "kind": "reject_once"}
                ]
            }}))
            .await;
    }
    let Inbound::Notification(note) = rx.recv().await.unwrap() else {
        panic!()
    };
    assert_eq!(note["update"]["content"]["text"], "hi");
    let Inbound::Permission {
        request: first,
        responder: r7,
    } = rx.recv().await.unwrap()
    else {
        panic!()
    };
    let Inbound::Permission {
        request: second,
        responder: r8,
    } = rx.recv().await.unwrap()
    else {
        panic!()
    };
    assert_eq!(
        first["toolCall"]["_meta"]["goose"]["toolCall"]["toolName"],
        "shell"
    );
    // Answer the second first: both are pending at once.
    r8.respond(answer::reject_once(&second)).unwrap();
    let mut ti = serde_json::Map::new();
    ti.insert("shellProfile".into(), json!("readonly"));
    r7.respond(answer::allow_once(&first, ti)).unwrap();
    let a8 = agent.next().await;
    let a7 = agent.next().await;
    assert_eq!(a8["id"], 8);
    assert_eq!(
        a8["result"]["outcome"],
        json!({"outcome": "selected", "optionId": "reject_once"})
    );
    assert_eq!(a7["id"], 7);
    assert_eq!(
        a7["result"]["outcome"],
        json!({"outcome": "selected", "optionId": "allow_once"})
    );
    assert_eq!(a7["result"]["_meta"]["ti"]["shellProfile"], "readonly");
}

#[test]
fn answers_never_pick_always_options() {
    let request = json!({"options": [
        {"optionId": "allow_always", "name": "Always", "kind": "allow_always"},
        {"optionId": "reject_always", "name": "Never", "kind": "reject_always"}
    ]});
    assert_eq!(
        answer::allow_once(&request, serde_json::Map::new()),
        answer::cancelled()
    );
    assert_eq!(answer::reject_once(&request), answer::cancelled());
    let offered = json!({"options": [
        {"optionId": "x1", "name": "Allow", "kind": "allow_once"},
        {"optionId": "x2", "name": "Allow always", "kind": "allow_always"},
        {"optionId": "x3", "name": "Deny", "kind": "reject_once"}
    ]});
    assert_eq!(
        answer::allow_once(&offered, serde_json::Map::new())["outcome"]["optionId"],
        "x1"
    );
    assert_eq!(answer::reject_once(&offered)["outcome"]["optionId"], "x3");
}

#[tokio::test]
async fn acp_error_preserves_data_and_unknown_session_matching_is_precise() {
    let (client, _rx, mut agent) = pair().await;
    let c = client.clone();
    let call = tokio::spawn(async move { c.prompt("s-gone", "hi").await });
    let req = agent.next().await;
    agent
        .send(json!({
            "jsonrpc": "2.0",
            "id": req["id"],
            "error": {
                "code": -32002,
                "message": "Resource not found",
                "data": "Session not found: s-gone"
            }
        }))
        .await;
    let err = call.await.unwrap().unwrap_err();
    assert_eq!(err.code, -32002);
    assert_eq!(err.data.as_deref(), Some("Session not found: s-gone"));
    assert!(err.is_unknown_session());

    // Positive cases.
    for err in [
        AcpError {
            code: -32002,
            message: "Resource not found".into(),
            data: None,
        },
        AcpError {
            code: -32002,
            message: String::new(),
            data: None,
        },
        AcpError {
            code: -32602,
            message: "Unknown session s1".into(),
            data: None,
        },
        AcpError {
            code: -32603,
            message: "Internal error".into(),
            data: Some("{\"detail\":\"session does not exist\"}".into()),
        },
        AcpError {
            code: -32602,
            message: "No such session".into(),
            data: None,
        },
        AcpError {
            code: -32602,
            message: "Invalid session id".into(),
            data: None,
        },
    ] {
        assert!(err.is_unknown_session(), "expected true for {err:?}");
    }

    // Negative cases: non-session errors must NOT clear session_id.
    for err in [
        AcpError {
            code: -32603,
            message: "file not found in session".into(),
            data: None,
        },
        AcpError {
            code: -32002,
            message: "File not found: README.md".into(),
            data: None,
        },
        AcpError {
            code: -32002,
            message: "Resource not found".into(),
            data: Some("path /tmp/missing.txt".into()),
        },
        AcpError {
            code: -32002,
            message: "Model not found".into(),
            data: None,
        },
    ] {
        assert!(!err.is_unknown_session(), "expected false for {err:?}");
    }
}
