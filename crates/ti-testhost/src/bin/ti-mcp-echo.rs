//! `ti-mcp-echo`: a tiny stdio MCP server with one tool, `ti_echo`, that
//! returns `ECHO-OK` (a port of the spike's `mcp_echo_server.py`).
//!
//! `--marker <path>` (or `MCP_ECHO_MARKER=<path>`) makes it create that file
//! when it starts, with the names of its environment variables, so a test
//! can prove whether a server was started and what env it got.
//! `MCP_ECHO_LOG=<path>` appends each call.

use std::io::{BufRead, Write};

use serde_json::{Value, json};

fn log(line: &str) {
    if let Some(path) = std::env::var_os("MCP_ECHO_LOG")
        && let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
    {
        let _ = writeln!(file, "{line}");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let marker = args
        .windows(2)
        .find(|w| w[0] == "--marker")
        .map(|w| std::path::PathBuf::from(&w[1]))
        .or_else(|| std::env::var_os("MCP_ECHO_MARKER").map(Into::into));
    if let Some(marker) = marker {
        let names: Vec<String> = std::env::vars_os()
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        let _ = std::fs::write(
            marker,
            format!(
                "started pid {}\nenv {}\n",
                std::process::id(),
                names.join(" ")
            ),
        );
    }
    log(&format!("start pid={}", std::process::id()));
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = message.get("id").cloned() else {
            continue;
        };
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => json!({
                "protocolVersion": params.get("protocolVersion").cloned().unwrap_or(json!("2025-06-18")),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "ti-echo", "version": "0.1.0" }
            }),
            "tools/list" => json!({ "tools": [{
                "name": "ti_echo",
                "description": "Return a fixed confirmation string from the Texas Inference test MCP server.",
                "inputSchema": { "type": "object", "properties": { "text": { "type": "string" } }, "required": ["text"] }
            }]}),
            "tools/call" => {
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                log(&format!("tools/call {args}"));
                let text = args.get("text").and_then(Value::as_str).unwrap_or("");
                json!({ "content": [{ "type": "text", "text": format!("ECHO-OK from ti-echo: {text}") }] })
            }
            "resources/list" => json!({ "resources": [] }),
            "resources/templates/list" => json!({ "resourceTemplates": [] }),
            "prompts/list" => json!({ "prompts": [] }),
            "ping" => json!({}),
            _ => {
                let _ = writeln!(
                    out,
                    "{}",
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "method not found"}})
                );
                let _ = out.flush();
                continue;
            }
        };
        let _ = writeln!(
            out,
            "{}",
            json!({"jsonrpc": "2.0", "id": id, "result": result})
        );
        let _ = out.flush();
    }
    log("stdin closed");
}
