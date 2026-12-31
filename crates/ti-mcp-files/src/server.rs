//! The `ti-files` stdio MCP server (spec 6.12). Goose starts it per session
//! with `--root <project root>`. It speaks newline-delimited JSON-RPC 2.0
//! with the MCP shapes `initialize`, `tools/list`, `tools/call`, and `ping`.
//!
//! Every path goes through `ti-pathguard`: AppData and anything outside the
//! root are refused, links are resolved before the check, and files open
//! with `O_NOFOLLOW`. The core's policy checks each call again.

use std::io::{BufRead, Write};

use serde_json::{Value, json};
use ti_pathguard::ProjectRoot;

use crate::tools;

/// MCP protocol versions this server accepts. It answers with the client's
/// version when it is one of these, else the newest.
pub const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

fn reply(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// Handles one message. `None` for notifications.
pub fn handle(root: &ProjectRoot, message: &Value) -> Option<Value> {
    let id = message.get("id")?.clone();
    let method = message.get("method").and_then(Value::as_str).unwrap_or("");
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    Some(match method {
        "initialize" => {
            let asked = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("");
            let version = PROTOCOL_VERSIONS
                .iter()
                .find(|v| **v == asked)
                .copied()
                .unwrap_or(PROTOCOL_VERSIONS[0]);
            reply(
                &id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": "ti-files", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": "Read and search files inside the user's project. Report a recovery with note_recovery and ask the user to decide with escalate."
                }),
            )
        }
        "ping" => reply(&id, json!({})),
        "resources/list" => reply(&id, json!({ "resources": [] })),
        "resources/templates/list" => reply(&id, json!({ "resourceTemplates": [] })),
        "prompts/list" => reply(&id, json!({ "prompts": [] })),
        "tools/list" => reply(&id, json!({ "tools": tools::list() })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            match tools::call(root, name, &args) {
                Ok(text) => reply(
                    &id,
                    json!({ "content": [{ "type": "text", "text": text }], "isError": false }),
                ),
                Err(tools::ToolError::UnknownTool) => {
                    error(&id, -32602, &format!("unknown tool {name}"))
                }
                Err(err) => reply(
                    &id,
                    json!({ "content": [{ "type": "text", "text": err.to_string() }], "isError": true }),
                ),
            }
        }
        _ => error(&id, -32601, "method not found"),
    })
}

/// Serves stdin and stdout until stdin closes.
pub fn serve(root: &ProjectRoot) -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let answer = match serde_json::from_str::<Value>(&line) {
            Ok(Value::Array(batch)) => {
                let answers: Vec<Value> = batch.iter().filter_map(|m| handle(root, m)).collect();
                (!answers.is_empty()).then_some(Value::Array(answers))
            }
            Ok(message) => handle(root, &message),
            Err(_) => Some(error(&Value::Null, -32700, "parse error")),
        };
        if let Some(answer) = answer {
            writeln!(out, "{answer}")?;
            out.flush()?;
        }
    }
    Ok(())
}
