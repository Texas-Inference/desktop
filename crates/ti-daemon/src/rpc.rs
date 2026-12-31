//! Hardened local JSON-RPC server for `ti-daemon` (RFC-1 Section 8.3, Ticket L6).
//!
//! Security invariants enforced on every request:
//! - Binds ONLY to a `0o600` Unix domain socket (default on Unix) or literal
//!   `127.0.0.1:<port>` / `[::1]:<port>` loopback TCP (`0.0.0.0` refused).
//! - Rejects ANY request carrying an `Origin` header with `403 Forbidden` and
//!   emits ZERO CORS headers.
//! - Enforces a strict `Host` header allowlist (`127.0.0.1:<port>`, `[::1]:<port>`,
//!   or `localhost` on UDS), rejecting mismatches with `403 Forbidden`.
//! - Requires `Content-Type: application/json` (`415`) and a 256 KiB body cap.
//! - Requires constant-time `Authorization: Bearer <token>` on `/rpc` (`401`).
//! - Never allows remote/headless RPC to promote a probation rule
//!   (`interactive_confirmed` is hard-coded `false`).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ti_core::app::probation::{ProbationDecideResponse, ProbationDecision, ProbationListResponse};
use ti_core::app::{CommandError, CommandResult};
use ti_core::loop_engine::{
    LoopControlAction, LoopControlResponse, LoopEnqueueResponse, LoopStatusResponse,
};

use crate::pairing::{PairingError, PairingStore, now_unix_ms};

/// Hard cap on JSON-RPC request bodies (256 KiB).
pub const MAX_RPC_BODY_BYTES: usize = 256 * 1024;

/// Allowed bind targets for `ti-daemon`. Non-loopback TCP is unconditionally refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindTarget {
    #[cfg(unix)]
    UnixSocket(PathBuf),
    LoopbackTcp(SocketAddr),
}

/// Validates a loopback TCP bind address string (`127.0.0.1:<port>` or `[::1]:<port>`).
/// Refuses `0.0.0.0`, `::`, LAN IPs, and hostnames.
pub fn parse_loopback_tcp(raw: &str) -> Result<SocketAddr, String> {
    let addr: SocketAddr = raw.parse().map_err(|_| {
        format!("Invalid socket address '{raw}'. Use 127.0.0.1:<port> or [::1]:<port>.")
    })?;
    if !addr.ip().is_loopback() {
        return Err(format!(
            "Refusing to bind non-loopback address '{addr}'. Only 127.0.0.1 or ::1 is permitted."
        ));
    }
    Ok(addr)
}

#[derive(Debug, Clone)]
pub enum HostPolicy {
    LoopbackTcp { port: u16 },
    UnixSocket,
}

impl HostPolicy {
    pub fn allows(&self, host_header: &str) -> bool {
        let host = host_header.trim().to_ascii_lowercase();
        if host.is_empty() {
            return false;
        }
        match self {
            Self::LoopbackTcp { port } => {
                host == format!("127.0.0.1:{port}") || host == format!("[::1]:{port}")
            }
            Self::UnixSocket => {
                if host == "localhost" || host == "127.0.0.1" || host == "[::1]" {
                    return true;
                }
                for prefix in ["localhost:", "127.0.0.1:", "[::1]:"] {
                    if let Some(port) = host.strip_prefix(prefix) {
                        return !port.is_empty()
                            && port.bytes().all(|b| b.is_ascii_digit())
                            && port.parse::<u16>().is_ok();
                    }
                }
                false
            }
        }
    }
}

/// Backend operations dispatched by `ti-daemon`'s JSON-RPC endpoint.
pub trait DaemonBackend: Send + Sync + 'static {
    fn loop_enqueue(
        &self,
        project_id: &str,
        title: String,
        prompt: String,
        start_stage: &str,
        source: String,
        priority: u32,
    ) -> CommandResult<LoopEnqueueResponse>;

    fn loop_control(
        &self,
        project_id: &str,
        action: LoopControlAction,
    ) -> CommandResult<LoopControlResponse>;

    fn loop_status(&self, project_id: Option<&str>) -> CommandResult<LoopStatusResponse>;

    fn probation_list(&self) -> CommandResult<ProbationListResponse>;

    /// `interactive_confirmed` is ALWAYS `false` for headless/remote RPC callers.
    fn probation_decide(
        &self,
        rule_id: &str,
        decision: ProbationDecision,
        expected_old: Option<&str>,
    ) -> CommandResult<ProbationDecideResponse>;
}

pub struct RpcState {
    pub pairing: Arc<PairingStore>,
    pub backend: Arc<dyn DaemonBackend>,
    pub host_policy: HostPolicy,
    pub started_at: Instant,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RpcRequest {
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RpcSuccess<T: Serialize> {
    ok: bool,
    result: T,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RpcErrorBody {
    ok: bool,
    code: String,
    message: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PairApproveRequest {
    code: String,
    client_name: String,
}

fn json_error(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (
        status,
        axum::Json(RpcErrorBody {
            ok: false,
            code: code.to_string(),
            message: message.into(),
        }),
    )
        .into_response()
}

fn check_http_invariants(
    method: &Method,
    headers: &HeaderMap,
    host_policy: &HostPolicy,
) -> Option<Response> {
    // 1. Reject ANY Origin header with 403 Forbidden (zero CORS headers emitted).
    if headers.contains_key(header::ORIGIN) {
        return Some(json_error(
            StatusCode::FORBIDDEN,
            "origin_forbidden",
            "Browser Origin headers are forbidden on local daemon RPC.",
        ));
    }

    // 2. Enforce strict Host allowlist.
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !host_policy.allows(host) {
        return Some(json_error(
            StatusCode::FORBIDDEN,
            "host_forbidden",
            "Host header is not on the strict loopback allowlist.",
        ));
    }

    // 3. Require Content-Type: application/json on POST requests before body parsing.
    if *method == Method::POST {
        let content_type = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let media_type = content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if media_type != "application/json" {
            return Some(json_error(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "unsupported_media_type",
                "Content-Type must be application/json.",
            ));
        }
    }

    None
}

async fn enforce_http_security(
    State(state): State<Arc<RpcState>>,
    req: Request,
    next: Next,
) -> Response {
    if let Some(resp) = check_http_invariants(req.method(), req.headers(), &state.host_policy) {
        return resp;
    }
    next.run(req).await
}

fn extract_bearer(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    raw.strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

async fn handle_pair_approve(
    State(state): State<Arc<RpcState>>,
    axum::Json(req): axum::Json<PairApproveRequest>,
) -> Response {
    match state
        .pairing
        .approve_code(&req.code, &req.client_name, now_unix_ms())
    {
        Ok((client, token)) => (
            StatusCode::OK,
            axum::Json(RpcSuccess {
                ok: true,
                result: json!({
                    "clientId": client.client_id,
                    "clientName": client.client_name,
                    "token": token,
                    "pairedAtMs": client.paired_at_ms,
                }),
            }),
        )
            .into_response(),
        Err(PairingError::LockedOut { retry_after_ms }) => json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "pairing_locked_out",
            format!(
                "Pairing locked out after 5 failed attempts. Retry after {}s.",
                retry_after_ms.div_ceil(1000)
            ),
        ),
        Err(PairingError::InvalidOrExpiredCode) => json_error(
            StatusCode::UNAUTHORIZED,
            "invalid_pairing_code",
            "Invalid or expired pairing code.",
        ),
        Err(PairingError::InvalidClientName(msg)) => {
            json_error(StatusCode::BAD_REQUEST, "invalid_client_name", msg)
        }
        Err(PairingError::Tampered(msg)) => {
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "app_data_tampered", msg)
        }
        Err(PairingError::Io(msg)) => {
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "pairing_io", msg)
        }
    }
}

async fn handle_rpc(
    State(state): State<Arc<RpcState>>,
    headers: HeaderMap,
    axum::Json(req): axum::Json<RpcRequest>,
) -> Response {
    let Some(token) = extract_bearer(&headers) else {
        return json_error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Missing Authorization: Bearer <token> header.",
        );
    };

    match state.pairing.verify_bearer(token) {
        Ok(Some(_client_id)) => {}
        Ok(None) => {
            return json_error(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "Invalid bearer token.",
            );
        }
        Err(PairingError::Tampered(msg)) => {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, "app_data_tampered", msg);
        }
        Err(err) => {
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "auth_error",
                err.to_string(),
            );
        }
    }

    let result: CommandResult<Value> = dispatch_method(&state, &req.method, req.params);
    match result {
        Ok(val) => (
            StatusCode::OK,
            axum::Json(RpcSuccess {
                ok: true,
                result: val,
            }),
        )
            .into_response(),
        Err(err) => {
            let status = match err.code.as_str() {
                "interactive_confirm_required" => StatusCode::FORBIDDEN,
                "method_not_found" => StatusCode::NOT_FOUND,
                "invalid_params" | "invalid_stage" | "invalid_date" => StatusCode::BAD_REQUEST,
                "app_data_tampered" => StatusCode::INTERNAL_SERVER_ERROR,
                _ => StatusCode::UNPROCESSABLE_ENTITY,
            };
            json_error(status, &err.code, err.message)
        }
    }
}

fn dispatch_method(state: &RpcState, method: &str, params: Value) -> CommandResult<Value> {
    match method {
        "daemon_status" => {
            let clients = state
                .pairing
                .list_clients()
                .map_err(|e| CommandError::new("pairing_io", e.to_string()))?;
            Ok(json!({
                "status": "running",
                "uptimeMs": state.started_at.elapsed().as_millis() as u64,
                "pairedClients": clients.len(),
            }))
        }
        "loop_status" => {
            let project_id = params.get("projectId").and_then(Value::as_str);
            let res = state.backend.loop_status(project_id)?;
            serde_json::to_value(res).map_err(|e| CommandError::new("encode", e.to_string()))
        }
        "loop_enqueue" => {
            let project_id = req_str(&params, "projectId")?;
            let title = req_str(&params, "title")?.to_string();
            let prompt = req_str(&params, "prompt")?.to_string();
            let start_stage = params
                .get("startStage")
                .and_then(Value::as_str)
                .unwrap_or("Audit");
            let source = params
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or("daemon_rpc")
                .to_string();
            let priority = params
                .get("priority")
                .and_then(Value::as_u64)
                .map(|v| u32::try_from(v).unwrap_or(u32::MAX))
                .unwrap_or(0);
            let res = state.backend.loop_enqueue(
                project_id,
                title,
                prompt,
                start_stage,
                source,
                priority,
            )?;
            serde_json::to_value(res).map_err(|e| CommandError::new("encode", e.to_string()))
        }
        "loop_control" => {
            let project_id = req_str(&params, "projectId")?;
            let action: LoopControlAction =
                serde_json::from_value(params.get("action").cloned().unwrap_or(Value::Null))
                    .map_err(|_| {
                        CommandError::new(
                            "invalid_params",
                            "action must be one of start, pause, resume, stop.",
                        )
                    })?;
            let res = state.backend.loop_control(project_id, action)?;
            serde_json::to_value(res).map_err(|e| CommandError::new("encode", e.to_string()))
        }
        "probation_list" => {
            let res = state.backend.probation_list()?;
            serde_json::to_value(res).map_err(|e| CommandError::new("encode", e.to_string()))
        }
        "probation_decide" => {
            let rule_id = req_str(&params, "ruleId")?;
            let decision: ProbationDecision =
                serde_json::from_value(params.get("decision").cloned().unwrap_or(Value::Null))
                    .map_err(|_| {
                        CommandError::new(
                            "invalid_params",
                            "decision must be one of promote, retire, extend.",
                        )
                    })?;
            let expected_old = params.get("expectedOld").and_then(Value::as_str);
            // Headless RPC NEVER passes interactive_confirmed = true!
            let res = state
                .backend
                .probation_decide(rule_id, decision, expected_old)?;
            serde_json::to_value(res).map_err(|e| CommandError::new("encode", e.to_string()))
        }
        _ => Err(CommandError::new(
            "method_not_found",
            format!("Unknown RPC method '{method}'."),
        )),
    }
}

fn req_str<'a>(params: &'a Value, key: &str) -> CommandResult<&'a str> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CommandError::new("invalid_params", format!("Missing required field '{key}'."))
        })
}

/// Builds the hardened axum router with pre-parse `Origin`/`Host`/`Content-Type`
/// middleware across all routes/methods, zero CORS headers, and a 256 KiB body cap.
pub fn build_router(state: Arc<RpcState>) -> Router {
    Router::new()
        .route("/rpc", post(handle_rpc))
        .route("/pair/approve", post(handle_pair_approve))
        .layer(DefaultBodyLimit::max(MAX_RPC_BODY_BYTES))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            enforce_http_security,
        ))
        .with_state(state)
}

/// Prepares a Unix domain socket path with `0o700` parent dir, symlink refusal,
/// and `0o600` socket permissions (H2).
#[cfg(unix)]
pub fn bind_unix_socket_0600(path: &Path) -> std::io::Result<tokio::net::UnixListener> {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
    }
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "Refusing to bind Unix socket over a symlink.",
                ));
            }
            if meta.file_type().is_socket() {
                std::fs::remove_file(path)?;
            } else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    "Socket path already exists and is not a Unix socket.",
                ));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }

    let listener = tokio::net::UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Unix domain socket listener that verifies `peer_cred().uid() == geteuid()`
/// on every accepted connection, dropping mismatched peers before HTTP parsing (H2).
#[cfg(unix)]
pub struct PeerUidUnixListener {
    inner: tokio::net::UnixListener,
    expected_uid: u32,
}

#[cfg(unix)]
impl PeerUidUnixListener {
    pub fn new(inner: tokio::net::UnixListener) -> Self {
        let expected_uid = unsafe { libc::geteuid() };
        Self {
            inner,
            expected_uid,
        }
    }
}

#[cfg(unix)]
impl axum::serve::Listener for PeerUidUnixListener {
    type Io = tokio::net::UnixStream;
    type Addr = tokio::net::unix::SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            match self.inner.accept().await {
                Ok((stream, addr)) => match stream.peer_cred() {
                    Ok(cred) if cred.uid() == self.expected_uid => return (stream, addr),
                    Ok(cred) => {
                        tracing::warn!(
                            peer_uid = cred.uid(),
                            expected_uid = self.expected_uid,
                            "rejecting Unix socket connection from mismatched UID"
                        );
                        drop(stream);
                    }
                    Err(err) => {
                        tracing::warn!(%err, "rejecting Unix socket connection without peer credentials");
                        drop(stream);
                    }
                },
                Err(err) => {
                    tracing::warn!(%err, "Unix socket accept error");
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}

/// RAII cleanup guard that removes the Unix socket file on shutdown or drop.
#[cfg(unix)]
pub struct SocketCleanupGuard(pub PathBuf);

#[cfg(unix)]
impl Drop for SocketCleanupGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use http::Request;
    use http_body_util::BodyExt;
    use ti_core::events::LoopStage;
    use ti_core::loop_engine::{LoopLimits, LoopQuotaSummary, LoopRunState};
    use ti_core::store::integrity::Integrity;
    use tower::ServiceExt;

    struct StubBackend;

    impl DaemonBackend for StubBackend {
        fn loop_enqueue(
            &self,
            _project_id: &str,
            _title: String,
            _prompt: String,
            _start_stage: &str,
            _source: String,
            _priority: u32,
        ) -> CommandResult<LoopEnqueueResponse> {
            Ok(LoopEnqueueResponse {
                item_id: "item-1".into(),
                stage: LoopStage::Audit,
            })
        }

        fn loop_control(
            &self,
            _project_id: &str,
            action: LoopControlAction,
        ) -> CommandResult<LoopControlResponse> {
            let state = match action {
                LoopControlAction::Start | LoopControlAction::Resume => LoopRunState::Running,
                LoopControlAction::Pause => LoopRunState::Paused,
                LoopControlAction::Stop => LoopRunState::Stopped,
            };
            Ok(LoopControlResponse {
                state,
                active_slots: 0,
                frontier_paused_until_ms: None,
            })
        }

        fn loop_status(&self, _project_id: Option<&str>) -> CommandResult<LoopStatusResponse> {
            Ok(LoopStatusResponse {
                state: LoopRunState::Stopped,
                queue: vec![],
                limits: LoopLimits::default(),
                active_workers: 0,
                quota: LoopQuotaSummary {
                    billing_mode: ti_core::events::BillingMode::CodingPlan,
                    frontier_slots_active: 0,
                    frontier_slots_max: 2,
                    frontier_paused_until_ms: None,
                    local_slots_active: 0,
                    local_slots_max: 2,
                    daily_pct: 0,
                    weekly_pct: 0,
                    monthly_pct: 0,
                },
            })
        }

        fn probation_list(&self) -> CommandResult<ProbationListResponse> {
            Ok(ProbationListResponse { rules: vec![] })
        }

        fn probation_decide(
            &self,
            _rule_id: &str,
            decision: ProbationDecision,
            _expected_old: Option<&str>,
        ) -> CommandResult<ProbationDecideResponse> {
            if decision == ProbationDecision::Promote {
                return Err(CommandError::new(
                    "interactive_confirm_required",
                    "Promoting a probation rule requires interactive local confirmation.",
                ));
            }
            Err(CommandError::new("rule_not_found", "Rule not found."))
        }
    }

    fn test_app(dir: &Path) -> (Router, Arc<PairingStore>) {
        let key = zeroize::Zeroizing::new(vec![11u8; 32]);
        let integrity = Integrity::new(key, None, dir.join("integrity.json"));
        let pairing = Arc::new(PairingStore::new(dir.join("pairing.json"), integrity));
        let state = Arc::new(RpcState {
            pairing: pairing.clone(),
            backend: Arc::new(StubBackend),
            host_policy: HostPolicy::LoopbackTcp { port: 47891 },
            started_at: Instant::now(),
        });
        (build_router(state), pairing)
    }

    #[test]
    fn refuses_non_loopback_bind_addresses() {
        assert!(parse_loopback_tcp("0.0.0.0:8080").is_err());
        assert!(parse_loopback_tcp("[::]:8080").is_err());
        assert!(parse_loopback_tcp("192.168.1.50:8080").is_err());
        assert!(parse_loopback_tcp("127.0.0.1:47891").is_ok());
        assert!(parse_loopback_tcp("[::1]:47891").is_ok());
    }

    #[test]
    fn host_policy_unix_socket_requires_valid_u16_port() {
        let policy = HostPolicy::UnixSocket;
        assert!(policy.allows("localhost"));
        assert!(policy.allows("127.0.0.1"));
        assert!(policy.allows("[::1]"));
        assert!(policy.allows("localhost:47891"));
        assert!(policy.allows("127.0.0.1:8080"));
        assert!(policy.allows("[::1]:8080"));

        // H3: reject malformed/non-u16 port suffixes.
        assert!(!policy.allows("localhost:evil.com"));
        assert!(!policy.allows("127.0.0.1:999999"));
        assert!(!policy.allows("[::1]:abc"));
        assert!(!policy.allows("localhost:"));
        assert!(!policy.allows("localhost:+80"));
    }

    #[tokio::test]
    async fn middleware_rejects_origin_with_non_json_and_options_before_body_parse() {
        let dir = tempfile::tempdir().unwrap();
        let (app, _pairing) = test_app(dir.path());

        // H1: Origin + Content-Type: text/plain + non-JSON body MUST return 403 (not 415/400).
        let req = Request::builder()
            .method("POST")
            .uri("/rpc")
            .header(header::HOST, "127.0.0.1:47891")
            .header(header::ORIGIN, "https://evil.example")
            .header(header::CONTENT_TYPE, "text/plain")
            .body(Body::from("not json at all"))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert!(
            resp.headers()
                .keys()
                .all(|k| !k.as_str().starts_with("access-control-"))
        );

        // H1: OPTIONS preflight with Origin MUST also return 403 with zero CORS headers.
        let req = Request::builder()
            .method("OPTIONS")
            .uri("/rpc")
            .header(header::HOST, "127.0.0.1:47891")
            .header(header::ORIGIN, "https://evil.example")
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert!(
            resp.headers()
                .keys()
                .all(|k| !k.as_str().starts_with("access-control-"))
        );
    }

    #[tokio::test]
    async fn enforces_origin_host_auth_zero_cors_and_no_remote_promotion() {
        let dir = tempfile::tempdir().unwrap();
        let (app, pairing) = test_app(dir.path());

        // 1. Unauthenticated /rpc -> 401 Unauthorized.
        let req = Request::builder()
            .method("POST")
            .uri("/rpc")
            .header(header::HOST, "127.0.0.1:47891")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"method":"daemon_status"}"#))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        assert!(
            resp.headers()
                .keys()
                .all(|k| !k.as_str().starts_with("access-control-"))
        );

        // 2. Any Origin header -> 403 Forbidden and zero CORS headers.
        let req = Request::builder()
            .method("POST")
            .uri("/rpc")
            .header(header::HOST, "127.0.0.1:47891")
            .header(header::ORIGIN, "https://evil.example")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"method":"daemon_status"}"#))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert!(
            resp.headers()
                .keys()
                .all(|k| !k.as_str().starts_with("access-control-"))
        );

        // 3. Invalid Host header -> 403 Forbidden.
        let req = Request::builder()
            .method("POST")
            .uri("/rpc")
            .header(header::HOST, "evil.example:47891")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"method":"daemon_status"}"#))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // 4. Pair validly via /pair/approve and verify authenticated RPC + remote promote refusal.
        let code = pairing.create_code("cli", now_unix_ms()).unwrap();
        let req = Request::builder()
            .method("POST")
            .uri("/pair/approve")
            .header(header::HOST, "127.0.0.1:47891")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "code": code.code, "clientName": "test-cli" }).to_string(),
            ))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let token = body["result"]["token"].as_str().unwrap().to_string();

        // Authenticated daemon_status -> 200 OK.
        let req = Request::builder()
            .method("POST")
            .uri("/rpc")
            .header(header::HOST, "127.0.0.1:47891")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::from(r#"{"method":"daemon_status"}"#))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Authenticated probation_decide("promote") -> 403 interactive_confirm_required.
        let req = Request::builder()
            .method("POST")
            .uri("/rpc")
            .header(header::HOST, "127.0.0.1:47891")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::from(
                r#"{"method":"probation_decide","params":{"ruleId":"prob-1","decision":"promote"}}"#,
            ))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["code"], "interactive_confirm_required");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_socket_is_0600_and_removed_on_drop() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("daemon.sock");
        {
            let _listener = bind_unix_socket_0600(&sock).unwrap();
            let _guard = SocketCleanupGuard(sock.clone());
            let mode = std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        assert!(!sock.exists());
    }
}
