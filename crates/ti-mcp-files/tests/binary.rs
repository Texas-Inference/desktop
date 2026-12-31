//! Runs the built binary. Having an integration test also makes
//! `cargo test --workspace` build `target/<profile>/ti-mcp-files`, which the
//! core's self-test tests run under the sandbox.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

#[test]
fn probe_flag_needs_its_arguments_and_other_modes_exit_2() {
    let exe = env!("CARGO_BIN_EXE_ti-mcp-files");
    let status = Command::new(exe).arg("--sandbox-probe").status().unwrap();
    assert_eq!(status.code(), Some(2));
    let status = Command::new(exe).status().unwrap();
    assert_eq!(status.code(), Some(2));
}

#[test]
fn speaks_mcp_over_stdio() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.md"), "hello").unwrap();
    let exe = env!("CARGO_BIN_EXE_ti-mcp-files");
    let mut child = Command::new(exe)
        .arg("--root")
        .arg(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut ask = |line: &str| -> serde_json::Value {
        writeln!(stdin, "{line}").unwrap();
        if line.contains("notifications/") {
            return serde_json::Value::Null;
        }
        stdin.flush().unwrap();
        let mut answer = String::new();
        out.read_line(&mut answer).unwrap();
        serde_json::from_str(&answer).unwrap()
    };
    let init = ask(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#,
    );
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(init["result"]["serverInfo"]["name"], "ti-files");
    ask(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    let tools = ask(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
    assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 6);
    let read = ask(
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"read_file","arguments":{"path":"a.md"}}}"#,
    );
    assert_eq!(read["result"]["content"][0]["text"], "hello");
    assert_eq!(read["result"]["isError"], false);
    let refused = ask(
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"read_file","arguments":{"path":"/etc/passwd"}}}"#,
    );
    assert_eq!(refused["result"]["isError"], true);
    let unknown = ask(r#"{"jsonrpc":"2.0","id":5,"method":"nope"}"#);
    assert_eq!(unknown["error"]["code"], -32601);
    drop(ask);
    drop(stdin);
    assert!(child.wait().unwrap().success());
}
