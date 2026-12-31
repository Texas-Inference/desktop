//! The ACP client (spec 6.11): the official `agent-client-protocol` 2.2.0
//! crate, client side, over the child's stdio.
//!
//! The crate runs handlers inside its dispatch loop, so the handlers here
//! only push into an unbounded queue and return at once: the reader never
//! blocks on the UI, and nothing is dropped. Permission requests carry their
//! `Responder`, so the broker answers them later, in any order.

use std::path::Path;

use agent_client_protocol::schema::v1::{
    CancelNotification, InitializeRequest, LoadSessionRequest, NewSessionRequest, PromptRequest,
    RequestPermissionRequest, RequestPermissionResponse, SessionNotification,
    SetSessionModeRequest,
};
use agent_client_protocol::{Agent, Client, ConnectionTo, Responder};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

/// ACP protocol version the core speaks.
pub const PROTOCOL_VERSION: u32 = 1;
pub const CLIENT_NAME: &str = "texas-inference-desktop";
pub const MODE_APPROVE: &str = "approve";

/// One message from the agent, in arrival order.
pub enum Inbound {
    /// `session/update` params as JSON.
    Notification(Value),
    /// `session/request_permission` params as JSON, with its responder.
    Permission {
        request: Value,
        responder: PermissionResponder,
    },
    /// The connection ended.
    Closed,
}

/// Answers one permission request, once.
pub struct PermissionResponder(Responder<RequestPermissionResponse>);

impl PermissionResponder {
    /// Sends the response (JSON of `RequestPermissionResponse`). Only the
    /// broker builds these, with `allow_once`, `reject_once`, or `cancelled`.
    pub fn respond(self, response: Value) -> Result<(), AcpError> {
        let response: RequestPermissionResponse = from_json(response)?;
        self.0.respond(response).map_err(AcpError::from)
    }
}

impl std::fmt::Debug for Inbound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Inbound::Notification(v) => write!(f, "Notification({v})"),
            Inbound::Permission { request, .. } => write!(f, "Permission({request})"),
            Inbound::Closed => write!(f, "Closed"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("ACP error {code}: {message}")]
pub struct AcpError {
    pub code: i32,
    pub message: String,
    pub data: Option<String>,
}

impl AcpError {
    /// True when the agent rejected a request because the session id is not
    /// loaded in the current agent process.
    pub fn is_unknown_session(&self) -> bool {
        let has_phrase = |text: &str| {
            let lower = text.to_ascii_lowercase();
            lower.contains("session not found")
                || lower.contains("unknown session")
                || lower.contains("session does not exist")
                || lower.contains("no such session")
                || lower.contains("invalid session")
        };
        if has_phrase(&self.message) || self.data.as_deref().is_some_and(has_phrase) {
            return true;
        }
        if self.code == -32002 {
            let msg = self.message.trim().to_ascii_lowercase();
            let data = self
                .data
                .as_deref()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if msg.is_empty()
                || ((msg == "resource not found" || msg == "not found")
                    && (data.is_empty() || data.contains("session")))
                || (msg.contains("resource not found") && data.contains("session"))
            {
                return true;
            }
        }
        false
    }
}

impl From<agent_client_protocol::Error> for AcpError {
    fn from(err: agent_client_protocol::Error) -> Self {
        let value = serde_json::to_value(&err).unwrap_or(Value::Null);
        let data = value.get("data").and_then(|d| match d {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            other => Some(other.to_string()),
        });
        Self {
            code: value.get("code").and_then(Value::as_i64).unwrap_or(-32603) as i32,
            message: value
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| err.to_string()),
            data,
        }
    }
}

fn local(message: impl Into<String>) -> AcpError {
    AcpError {
        code: -32603,
        message: message.into(),
        data: None,
    }
}

fn from_json<T: DeserializeOwned>(value: Value) -> Result<T, AcpError> {
    serde_json::from_value(value).map_err(|e| local(format!("bad ACP shape: {e}")))
}

/// What `session/new` or `session/load` returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionStarted {
    pub session_id: String,
    /// `modes.currentModeId`, when the agent reports modes.
    pub current_mode: Option<String>,
}

#[derive(Clone)]
pub struct AcpClient {
    cx: ConnectionTo<Agent>,
}

impl AcpClient {
    /// Connects over the agent's stdin and stdout. The returned queue gets
    /// every notification and permission request.
    pub async fn connect<W, R>(
        stdin: W,
        stdout: R,
    ) -> Result<(Self, mpsc::UnboundedReceiver<Inbound>), AcpError>
    where
        W: AsyncWrite + Send + Unpin + 'static,
        R: AsyncRead + Send + Unpin + 'static,
    {
        let (tx, rx) = mpsc::unbounded_channel();
        let (cx_tx, cx_rx) = tokio::sync::oneshot::channel();
        let transport =
            agent_client_protocol::ByteStreams::new(stdin.compat_write(), stdout.compat());
        let notes = tx.clone();
        let requests = tx.clone();
        let closed = tx;
        tokio::spawn(async move {
            let _ = Client
                .builder()
                .on_receive_notification(
                    async move |notification: SessionNotification, _cx| {
                        let value = serde_json::to_value(&notification).unwrap_or(Value::Null);
                        let _ = notes.send(Inbound::Notification(value));
                        Ok(())
                    },
                    agent_client_protocol::on_receive_notification!(),
                )
                .on_receive_request(
                    async move |request: RequestPermissionRequest, responder, _cx| {
                        let value = serde_json::to_value(&request).unwrap_or(Value::Null);
                        let _ = requests.send(Inbound::Permission {
                            request: value,
                            responder: PermissionResponder(responder),
                        });
                        Ok(())
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_with(transport, async move |cx| {
                    let _ = cx_tx.send(cx.clone());
                    cx.incoming_closed().await;
                    Ok(())
                })
                .await;
            let _ = closed.send(Inbound::Closed);
        });
        let cx = cx_rx
            .await
            .map_err(|_| local("the agent closed the connection"))?;
        Ok((Self { cx }, rx))
    }

    /// `initialize` with the spec 6.11 capabilities. Returns the protocol
    /// version the agent answered.
    pub async fn initialize(&self, version: &str) -> Result<u32, AcpError> {
        let request: InitializeRequest = from_json(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "clientCapabilities": {
                "fs": { "readTextFile": false, "writeTextFile": false },
                "terminal": false
            },
            "clientInfo": { "name": CLIENT_NAME, "version": version }
        }))?;
        let response = self.cx.send_request(request).block_task().await?;
        let value = serde_json::to_value(&response).unwrap_or(Value::Null);
        value
            .get("protocolVersion")
            .and_then(Value::as_u64)
            .map(|v| v as u32)
            .ok_or_else(|| local("initialize answered without a protocol version"))
    }

    fn started(value: Value, session_id: Option<&str>) -> Result<SessionStarted, AcpError> {
        let session_id = match session_id {
            Some(id) => id.to_string(),
            None => value
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| local("session/new answered without a session id"))?
                .to_string(),
        };
        Ok(SessionStarted {
            session_id,
            current_mode: value
                .pointer("/modes/currentModeId")
                .and_then(Value::as_str)
                .map(str::to_string),
        })
    }

    /// `session/new { cwd, mcpServers }`.
    pub async fn new_session(
        &self,
        cwd: &Path,
        mcp_servers: Vec<Value>,
    ) -> Result<SessionStarted, AcpError> {
        let request: NewSessionRequest =
            from_json(json!({ "cwd": cwd, "mcpServers": mcp_servers }))?;
        let response = self.cx.send_request(request).block_task().await?;
        Self::started(serde_json::to_value(&response).unwrap_or(Value::Null), None)
    }

    /// `session/load { sessionId, cwd, mcpServers }`. The caller suppresses UI
    /// emission while the history replays.
    pub async fn load_session(
        &self,
        session_id: &str,
        cwd: &Path,
        mcp_servers: Vec<Value>,
    ) -> Result<SessionStarted, AcpError> {
        let request: LoadSessionRequest = from_json(json!({
            "sessionId": session_id, "cwd": cwd, "mcpServers": mcp_servers
        }))?;
        let response = self.cx.send_request(request).block_task().await?;
        Self::started(
            serde_json::to_value(&response).unwrap_or(Value::Null),
            Some(session_id),
        )
    }

    /// `session/set_mode { modeId: "approve" }`.
    pub async fn set_mode_approve(&self, session_id: &str) -> Result<(), AcpError> {
        let request: SetSessionModeRequest = from_json(json!({
            "sessionId": session_id, "modeId": MODE_APPROVE
        }))?;
        self.cx.send_request(request).block_task().await?;
        Ok(())
    }

    /// `session/prompt` with one text block. Returns the `stopReason`.
    pub async fn prompt(&self, session_id: &str, text: &str) -> Result<String, AcpError> {
        let request: PromptRequest = from_json(json!({
            "sessionId": session_id,
            "prompt": [{ "type": "text", "text": text }]
        }))?;
        let response = self.cx.send_request(request).block_task().await?;
        let value = serde_json::to_value(&response).unwrap_or(Value::Null);
        Ok(value
            .get("stopReason")
            .and_then(Value::as_str)
            .unwrap_or("end_turn")
            .to_string())
    }

    /// `session/cancel` (a notification).
    pub fn cancel(&self, session_id: &str) -> Result<(), AcpError> {
        let notification: CancelNotification = from_json(json!({ "sessionId": session_id }))?;
        self.cx
            .send_notification(notification)
            .map_err(AcpError::from)
    }
}

/// The permission answers the core ever sends (spec 6.9): `allow_once` or
/// `reject_once` (picked by kind from the offered options), or `cancelled`.
pub mod answer {
    use serde_json::{Map, Value, json};

    fn option_of_kind(request: &Value, kind: &str) -> Option<String> {
        request
            .get("options")
            .and_then(Value::as_array)?
            .iter()
            .find(|o| o.get("kind").and_then(Value::as_str) == Some(kind))
            .and_then(|o| o.get("optionId").and_then(Value::as_str))
            .map(str::to_string)
    }

    /// `allow_once` with `_meta.ti`. Falls back to `reject_once` when the
    /// agent offered no one-time allow (never `allow_always`).
    pub fn allow_once(request: &Value, ti: Map<String, Value>) -> Value {
        match option_of_kind(request, "allow_once") {
            Some(id) => json!({
                "outcome": { "outcome": "selected", "optionId": id },
                "_meta": { "ti": Value::Object(ti) }
            }),
            None => reject_once(request),
        }
    }

    /// `reject_once`, or `cancelled` when the agent offered no one-time reject.
    pub fn reject_once(request: &Value) -> Value {
        match option_of_kind(request, "reject_once") {
            Some(id) => json!({ "outcome": { "outcome": "selected", "optionId": id } }),
            None => cancelled(),
        }
    }

    pub fn cancelled() -> Value {
        json!({ "outcome": { "outcome": "cancelled" } })
    }
}

#[cfg(test)]
#[path = "acp_client_tests.rs"]
pub(crate) mod tests;
