//! Scripted OpenAI-compatible upstream on loopback (a port of the spike's
//! `mock_openai.py`). The core reaches it through the real pooled transport
//! (`test-upstream`), so the API key header, the model proxy, and the error
//! scrubber all run.
//!
//! A conversation's step is the number of assistant messages already in
//! the request, so a script runs in order across turns. A conversation whose
//! user text holds a subagent marker follows that subagent's steps.
//! Requests that offer no tools (titles, compaction) get a short text reply
//! and do not advance anything.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};

pub const MODEL: &str = "ti-mock";

/// One tool call of a step: the first offered tool whose name matches the
/// regex, with these arguments.
#[derive(Debug, Clone)]
pub struct Call {
    pub tool: String,
    pub args: Value,
}

/// One model reply.
#[derive(Debug, Clone, Default)]
pub struct Step {
    pub calls: Vec<Call>,
    /// Text sent with the tool calls, or the whole reply when there are none.
    pub text: Option<String>,
    /// Reply with `text` instead when no offered tool matches.
    pub or_text: Option<String>,
    /// Wait this long before answering (the watchdog test).
    pub delay: Duration,
}

impl Step {
    pub fn tool(tool: &str, args: Value) -> Self {
        Self {
            calls: vec![Call {
                tool: tool.to_string(),
                args,
            }],
            ..Self::default()
        }
    }

    pub fn tools(calls: Vec<(&str, Value)>) -> Self {
        Self {
            calls: calls
                .into_iter()
                .map(|(tool, args)| Call {
                    tool: tool.to_string(),
                    args,
                })
                .collect(),
            ..Self::default()
        }
    }

    pub fn text(text: &str) -> Self {
        Self {
            text: Some(text.to_string()),
            ..Self::default()
        }
    }

    pub fn say(mut self, text: &str) -> Self {
        self.text = Some(text.to_string());
        self
    }

    pub fn or_text(mut self, text: &str) -> Self {
        self.or_text = Some(text.to_string());
        self
    }

    pub fn delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

#[derive(Debug, Clone, Default)]
pub struct Script {
    pub main: Vec<Step>,
    /// Marker text to the steps of the subagent whose instructions hold it.
    pub subagents: Vec<(String, Vec<Step>)>,
    /// Answer every chat request 401 with the received `Authorization`
    /// header in the body (IT-04).
    pub echo_auth_401: bool,
}

/// One request the mock received.
#[derive(Debug, Clone)]
pub struct Recorded {
    pub path: String,
    pub auth: Option<String>,
    pub body: Value,
    /// Which script answered: `main`, a subagent marker, or `no-tools`.
    pub kind: String,
    pub step: usize,
}

impl Recorded {
    pub fn tool_names(&self) -> Vec<String> {
        tool_names(&self.body)
    }

    /// All message text of the request, every role.
    pub fn all_text(&self) -> String {
        self.body
            .get("messages")
            .and_then(Value::as_array)
            .map(|m| {
                m.iter()
                    .map(|m| text_of(m.get("content")))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    }

    pub fn system_text(&self) -> String {
        self.messages_of("system")
    }

    pub fn messages_of(&self, role: &str) -> String {
        self.body
            .get("messages")
            .and_then(Value::as_array)
            .map(|m| {
                m.iter()
                    .filter(|m| m.get("role").and_then(Value::as_str) == Some(role))
                    .map(|m| text_of(m.get("content")))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    }

    pub fn last_user_text(&self) -> String {
        self.body
            .get("messages")
            .and_then(Value::as_array)
            .and_then(|m| {
                m.iter()
                    .rev()
                    .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
            })
            .map(|m| text_of(m.get("content")))
            .unwrap_or_default()
    }
}

fn text_of(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn tool_names(body: &Value) -> Vec<String> {
    body.get("tools")
        .and_then(Value::as_array)
        .map(|tools| {
            tools
                .iter()
                .filter_map(|t| t.pointer("/function/name").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

struct State {
    script: Mutex<Script>,
    requests: Mutex<Vec<Recorded>>,
    counter: Mutex<u64>,
}

pub struct MockUpstream {
    addr: SocketAddr,
    state: Arc<State>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockUpstream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl MockUpstream {
    pub async fn start(script: Script) -> std::io::Result<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let state = Arc::new(State {
            script: Mutex::new(script),
            requests: Mutex::new(Vec::new()),
            counter: Mutex::new(0),
        });
        let served = state.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    continue;
                };
                let state = served.clone();
                tokio::spawn(async move {
                    let service = hyper::service::service_fn(move |req| {
                        let state = state.clone();
                        async move { Ok::<_, Infallible>(handle(state, req).await) }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        Ok(Self { addr, state, task })
    }

    /// `http://127.0.0.1:<port>/v1/`.
    pub fn base_url(&self) -> url::Url {
        url::Url::parse(&format!("http://{}/v1/", self.addr)).expect("valid URL")
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.state
            .requests
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn set_script(&self, script: Script) {
        *self.state.script.lock().unwrap_or_else(|p| p.into_inner()) = script;
    }

    /// Requests a script answered (not titles or other no-tool calls).
    pub fn scripted(&self, kind: &str) -> Vec<Recorded> {
        self.requests()
            .into_iter()
            .filter(|r| r.kind == kind)
            .collect()
    }
}

fn json_response(status: u16, value: Value) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(value.to_string())))
        .expect("valid response")
}

async fn handle(state: Arc<State>, req: Request<Incoming>) -> Response<Full<Bytes>> {
    let path = req.uri().path().to_string();
    let auth = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let raw = req
        .into_body()
        .collect()
        .await
        .map(|b| b.to_bytes())
        .unwrap_or_default();
    if path.ends_with("/models") {
        return json_response(
            200,
            json!({"object": "list", "data": [{"id": MODEL, "object": "model", "default": true, "context_length": 128000}]}),
        );
    }
    if !path.ends_with("/chat/completions") {
        return json_response(404, json!({"error": {"message": "not found"}}));
    }
    let body: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    let script = state
        .script
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    if script.echo_auth_401 {
        state
            .requests
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(Recorded {
                path,
                auth: auth.clone(),
                body,
                kind: "auth-echo".into(),
                step: 0,
            });
        return json_response(
            401,
            json!({"error": {"message": format!("invalid key: {}", auth.unwrap_or_default())}}),
        );
    }
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let tools = tool_names(&body);
    let user_text: String = messages
        .iter()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .map(|m| text_of(m.get("content")))
        .collect::<Vec<_>>()
        .join("\n");
    let (kind, steps) = match script
        .subagents
        .iter()
        .find(|(marker, _)| user_text.contains(marker.as_str()))
    {
        Some((marker, steps)) => (marker.clone(), steps.clone()),
        None => ("main".to_string(), script.main.clone()),
    };
    let index = messages
        .iter()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
        .count();
    let (kind, step) = if tools.is_empty() {
        (
            "no-tools".to_string(),
            Step::text("Texas Inference test session"),
        )
    } else {
        let step = steps
            .get(index)
            .cloned()
            .unwrap_or_else(|| Step::text("Done."));
        (kind, step)
    };
    state
        .requests
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .push(Recorded {
            path,
            auth,
            body: body.clone(),
            kind,
            step: index,
        });
    if !step.delay.is_zero() {
        tokio::time::sleep(step.delay).await;
    }
    let mut calls = Vec::new();
    for call in &step.calls {
        let found = regex::Regex::new(&call.tool)
            .ok()
            .and_then(|re| tools.iter().find(|t| re.is_match(t)).cloned());
        match found {
            Some(name) => calls.push((name, call.args.clone())),
            None => {
                calls.clear();
                break;
            }
        }
    }
    let text = if calls.is_empty() && !step.calls.is_empty() {
        Some(step.or_text.clone().unwrap_or_else(|| {
            format!(
                "MOCK: no offered tool matches {}",
                step.calls
                    .iter()
                    .map(|c| c.tool.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }))
    } else {
        step.text.clone()
    };
    let n = {
        let mut counter = state.counter.lock().unwrap_or_else(|p| p.into_inner());
        *counter += 1;
        *counter
    };
    let model = body.get("model").and_then(Value::as_str).unwrap_or(MODEL);
    let id = format!("chatcmpl-{n}");
    let usage = json!({"prompt_tokens": 1000 + 100 * index as u64, "completion_tokens": 20, "total_tokens": 1020 + 100 * index as u64});
    let finish = if calls.is_empty() {
        "stop"
    } else {
        "tool_calls"
    };
    let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    if !stream {
        let tool_calls: Vec<Value> = calls
            .iter()
            .enumerate()
            .map(|(i, (name, args))| {
                json!({"id": format!("call_{n}_{i}"), "type": "function", "function": {"name": name, "arguments": args.to_string()}})
            })
            .collect();
        let mut message = json!({"role": "assistant", "content": text});
        if !tool_calls.is_empty() {
            message["tool_calls"] = json!(tool_calls);
        }
        return json_response(
            200,
            json!({"id": id, "object": "chat.completion", "created": 0, "model": model,
                   "choices": [{"index": 0, "message": message, "finish_reason": finish}], "usage": usage}),
        );
    }
    let chunk = |delta: Value, finish: Option<&str>| {
        format!(
            "data: {}\n\n",
            json!({"id": id, "object": "chat.completion.chunk", "created": 0, "model": model,
                   "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]})
        )
    };
    let mut sse = chunk(json!({"role": "assistant", "content": ""}), None);
    if let Some(text) = &text {
        sse.push_str(&chunk(json!({"content": text}), None));
    }
    for (i, (name, args)) in calls.iter().enumerate() {
        sse.push_str(&chunk(
            json!({"tool_calls": [{"index": i, "id": format!("call_{n}_{i}"), "type": "function", "function": {"name": name, "arguments": ""}}]}),
            None,
        ));
        sse.push_str(&chunk(
            json!({"tool_calls": [{"index": i, "function": {"arguments": args.to_string()}}]}),
            None,
        ));
    }
    sse.push_str(&chunk(json!({}), Some(finish)));
    if body
        .pointer("/stream_options/include_usage")
        .and_then(Value::as_bool)
        == Some(true)
    {
        sse.push_str(&format!(
            "data: {}\n\n",
            json!({"id": id, "object": "chat.completion.chunk", "created": 0, "model": model, "choices": [], "usage": usage})
        ));
    }
    sse.push_str("data: [DONE]\n\n");
    Response::builder()
        .status(200)
        .header("content-type", "text/event-stream")
        .header("cache-control", "no-cache")
        .body(Full::new(Bytes::from(sse)))
        .expect("valid response")
}
