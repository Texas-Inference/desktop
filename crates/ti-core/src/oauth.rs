//! PKCE OAuth 2.0 loopback sign-in flow for Texas Inference Cloud Console (AB-306).
//!
//! Security invariants:
//! - Cryptographically random 32-byte base64url `state` and PKCE `code_verifier`
//!   with SHA-256 (`S256`) `code_challenge`.
//! - Ephemeral `127.0.0.1:0` loopback callback listener with strict 5-minute TTL,
//!   single-use callback, strict `GET /callback` path check, and constant-time
//!   `state` verification (`subtle::ConstantTimeEq`).
//! - Static HTML callback responses (`Content-Type: text/html; charset=utf-8`,
//!   `X-Content-Type-Options: nosniff`, `Cache-Control: no-store`,
//!   `Content-Security-Policy: default-src 'none'`) with zero reflected user input.
//! - Token exchange uses `EgressClient` (HTTPS/443 `console.texasinference.ai`
//!   only in production, zero redirects, no proxy) or `LoopbackClient` when
//!   explicitly configured for loopback testing.
//! - Returned API token is stored strictly in the OS keychain (`Account::ApiKey`),
//!   never written to disk and never logged or reflected in error messages.

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::task::JoinSet;
use ts_rs::TS;
use url::Url;
use zeroize::Zeroizing;

use crate::app::{CommandError, CommandResult};
use crate::egress::client::{EgressClient, LoopbackClient, check_loopback_url};
use crate::keychain::{Account, SecretStore};
use crate::paths::AppPaths;
use crate::secret::SecretString;

pub const DEFAULT_CONSOLE_BASE_URL: &str = "https://console.texasinference.ai";
pub const CLIENT_ID: &str = "ti-desktop";
pub const OAUTH_TTL: Duration = Duration::from_secs(300);

const USER_AGENT: &str = "texas-inference-desktop-oauth/1";
const RANDOM_BYTES: usize = 32;
const MAX_CALLBACK_REQUEST_BYTES: usize = 8 * 1024;
const MAX_CONCURRENT_CALLBACK_CONNS: usize = 8;
const CALLBACK_CONN_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_TOKEN_RESPONSE_BYTES: usize = 64 * 1024;

const HTML_SUCCESS: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Signed in</title></head><body><h1>Signed in to Texas Inference</h1><p>You can close this tab and return to the app.</p></body></html>";
const HTML_ERROR: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Sign-in failed</title></head><body><h1>Sign-in could not be completed</h1><p>Please return to the Texas Inference app and try again.</p></body></html>";
const HTML_NOT_FOUND: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Not found</title></head><body><p>Not found.</p></body></html>";

/// Returned immediately by `oauth_start` so the UI can show a waiting state and
/// expose a copyable sign-in link if the browser could not be opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../ui/src/core/types.gen.ts")]
pub struct OAuthStartResult {
    pub session_id: String,
    pub authorize_url: String,
    pub browser_opened: bool,
    #[ts(type = "number")]
    pub expires_at_ms: u64,
}

/// Returned by `oauth_complete` once the callback has been verified and the
/// token has been stored in the OS keychain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../ui/src/core/types.gen.ts")]
pub struct OAuthCompleteResult {
    pub signed_in: bool,
}

/// Generates `len_bytes` of OS-backed CSPRNG entropy encoded as base64url
/// without padding.
pub fn generate_random_b64url(len_bytes: usize) -> CommandResult<String> {
    let mut buf = vec![0u8; len_bytes];
    getrandom::fill(&mut buf)
        .map_err(|e| CommandError::new("oauth_rng", format!("CSPRNG failed: {e}")))?;
    Ok(URL_SAFE_NO_PAD.encode(&buf))
}

/// Computes the RFC 7636 PKCE `S256` code challenge for `verifier`.
pub fn pkce_s256_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

/// Constant-time comparison for OAuth `state` tokens.
pub fn constant_time_eq(expected: &str, actual: &str) -> bool {
    let a = expected.as_bytes();
    let b = actual.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    bool::from(a.ct_eq(b))
}

/// Builds the full OAuth authorization URL for `console_base_url`.
pub fn build_authorize_url(
    console_base_url: &str,
    redirect_uri: &str,
    code_challenge: &str,
    state: &str,
) -> CommandResult<String> {
    let trimmed = console_base_url.trim().trim_end_matches('/');
    let mut url = Url::parse(&format!("{trimmed}/oauth/authorize"))
        .map_err(|e| CommandError::new("oauth_url", format!("invalid console URL: {e}")))?;
    url.query_pairs_mut()
        .append_pair("client_id", CLIENT_ID)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("code_challenge", code_challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", state);
    Ok(url.into())
}

#[derive(Debug)]
enum CallbackOutcome {
    Code(String),
    Denied,
    TimedOut,
    Cancelled,
}

struct PendingSession {
    session_id: String,
    console_base_url: String,
    allow_loopback_http: bool,
    redirect_uri: String,
    code_verifier: SecretString,
    rx: Option<oneshot::Receiver<CallbackOutcome>>,
    abort: tokio::task::AbortHandle,
}

impl Drop for PendingSession {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

/// Holds at most one active loopback OAuth session. Starting a new session
/// cancels any previous pending session so ephemeral listeners never leak.
#[derive(Default, Clone)]
pub struct OAuthManager {
    inner: Arc<Mutex<Option<PendingSession>>>,
}

impl OAuthManager {
    /// Starts a new PKCE loopback OAuth session against `DEFAULT_CONSOLE_BASE_URL`.
    pub async fn start_default(&self) -> CommandResult<(String, String, u64)> {
        self.start_inner(DEFAULT_CONSOLE_BASE_URL, OAUTH_TTL, false)
            .await
    }

    /// Starts a PKCE loopback OAuth session with an explicit console base URL
    /// and TTL. Gated to test/upstream-harness builds so production code can
    /// only invoke `start_default()`.
    #[cfg(any(test, feature = "test-upstream"))]
    pub async fn start_with_options(
        &self,
        console_base_url: &str,
        ttl: Duration,
        allow_loopback_http: bool,
    ) -> CommandResult<(String, String, u64)> {
        self.start_inner(console_base_url, ttl, allow_loopback_http)
            .await
    }

    async fn start_inner(
        &self,
        console_base_url: &str,
        ttl: Duration,
        allow_loopback_http: bool,
    ) -> CommandResult<(String, String, u64)> {
        validate_console_base(console_base_url, allow_loopback_http)?;

        let state = generate_random_b64url(RANDOM_BYTES)?;
        let verifier = generate_random_b64url(RANDOM_BYTES)?;
        let challenge = pkce_s256_challenge(&verifier);
        let session_id = crate::ulid::new();

        let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|e| {
            CommandError::new(
                "oauth_bind",
                format!("Could not bind local OAuth callback listener: {e}"),
            )
        })?;
        let port = listener
            .local_addr()
            .map_err(|e| CommandError::new("oauth_bind", e.to_string()))?
            .port();
        let expected_host = format!("127.0.0.1:{port}");
        let redirect_uri = format!("http://{expected_host}/callback");
        let authorize_url =
            build_authorize_url(console_base_url, &redirect_uri, &challenge, &state)?;
        let expires_at_ms = now_ms().saturating_add(ttl.as_millis() as u64);

        let (tx, rx) = oneshot::channel();
        let expected_state = state;
        let handle = tokio::spawn(async move {
            let outcome = run_callback_listener(listener, expected_state, expected_host, ttl).await;
            let _ = tx.send(outcome);
        });

        let session = PendingSession {
            session_id: session_id.clone(),
            console_base_url: console_base_url.trim().trim_end_matches('/').to_string(),
            allow_loopback_http,
            redirect_uri,
            code_verifier: SecretString::new(verifier),
            rx: Some(rx),
            abort: handle.abort_handle(),
        };

        let mut guard = crate::lock(&self.inner);
        // Dropping any prior PendingSession aborts its listener task immediately.
        *guard = Some(session);

        Ok((session_id, authorize_url, expires_at_ms))
    }

    /// Waits for the single-use loopback callback, exchanges the authorization
    /// code with PKCE `code_verifier`, stores the returned API token strictly
    /// in the OS keychain (`Account::ApiKey`), and clears any saved local
    /// endpoint.
    pub async fn complete(
        &self,
        session_id: &str,
        paths: &AppPaths,
        secrets: Arc<dyn SecretStore>,
    ) -> CommandResult<OAuthCompleteResult> {
        let (console_base_url, allow_loopback_http, redirect_uri, code_verifier, rx) = {
            let mut guard = crate::lock(&self.inner);
            let Some(pending) = guard.as_mut() else {
                return Err(CommandError::new(
                    "oauth_missing",
                    "No sign-in session is in progress.",
                ));
            };
            if pending.session_id != session_id {
                return Err(CommandError::new(
                    "oauth_mismatch",
                    "That sign-in session is no longer active.",
                ));
            }
            let Some(rx) = pending.rx.take() else {
                return Err(CommandError::new(
                    "oauth_in_progress",
                    "Sign-in completion is already waiting for this session.",
                ));
            };
            (
                pending.console_base_url.clone(),
                pending.allow_loopback_http,
                pending.redirect_uri.clone(),
                pending.code_verifier.clone(),
                rx,
            )
        };

        let outcome = rx.await.unwrap_or(CallbackOutcome::Cancelled);

        // Always clear the pending session once the callback finishes (single-use).
        {
            let mut guard = crate::lock(&self.inner);
            if guard.as_ref().is_some_and(|s| s.session_id == session_id) {
                *guard = None;
            }
        }

        let code = match outcome {
            CallbackOutcome::Code(code) => code,
            CallbackOutcome::Denied => {
                return Err(CommandError::new(
                    "oauth_denied",
                    "Sign-in was declined or cancelled in the browser.",
                ));
            }
            CallbackOutcome::TimedOut => {
                return Err(CommandError::new(
                    "oauth_timeout",
                    "Sign-in timed out after 5 minutes. Start sign-in again.",
                ));
            }
            CallbackOutcome::Cancelled => {
                return Err(CommandError::new("cancelled", "Sign-in was cancelled."));
            }
        };

        let token = exchange_code_for_token(
            &console_base_url,
            allow_loopback_http,
            &code,
            &redirect_uri,
            &code_verifier,
        )
        .await?;

        secrets
            .set(&Account::ApiKey, &token)
            .map_err(|e| CommandError::new(e.code(), e.to_string()))?;
        crate::app::clear_local_endpoint(paths, secrets)?;

        Ok(OAuthCompleteResult { signed_in: true })
    }

    /// Cancels an active pending OAuth session and closes its loopback listener.
    pub fn cancel(&self, session_id: &str) {
        let mut guard = crate::lock(&self.inner);
        if guard.as_ref().is_some_and(|s| s.session_id == session_id) {
            *guard = None;
        }
    }
}

fn validate_console_base(console_base_url: &str, allow_loopback_http: bool) -> CommandResult<Url> {
    let trimmed = console_base_url.trim().trim_end_matches('/');
    let token_url = Url::parse(&format!("{trimmed}/oauth/token"))
        .map_err(|e| CommandError::new("oauth_url", format!("invalid console URL: {e}")))?;
    if allow_loopback_http {
        check_loopback_url(&token_url)
            .map_err(|e| CommandError::new("egress_refused", e.to_string()))?;
    } else {
        let client = EgressClient::new(USER_AGENT)
            .map_err(|e| CommandError::new("oauth_http", e.to_string()))?;
        client
            .check(&token_url)
            .map_err(|e| CommandError::new("egress_refused", e.to_string()))?;
    }
    Ok(token_url)
}

async fn run_callback_listener(
    listener: TcpListener,
    expected_state: String,
    expected_host: String,
    ttl: Duration,
) -> CallbackOutcome {
    let deadline = tokio::time::Instant::now() + ttl;
    let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_CALLBACK_CONNS));
    let (outcome_tx, mut outcome_rx) = mpsc::channel::<CallbackOutcome>(1);
    let expected_state = Arc::new(expected_state);
    let expected_host = Arc::new(expected_host);
    let mut tasks = JoinSet::new();

    let outcome = loop {
        tokio::select! {
            biased;
            maybe_outcome = outcome_rx.recv() => {
                break maybe_outcome.unwrap_or(CallbackOutcome::Cancelled);
            }
            _ = tokio::time::sleep_until(deadline) => {
                break CallbackOutcome::TimedOut;
            }
            accepted = listener.accept() => {
                let stream = match accepted {
                    Ok((stream, _)) => stream,
                    Err(_) => break CallbackOutcome::Cancelled,
                };
                let Ok(permit) = semaphore.clone().try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let state = Arc::clone(&expected_state);
                let host = Arc::clone(&expected_host);
                let tx = outcome_tx.clone();
                tasks.spawn(async move {
                    let _permit = permit;
                    if let Some(outcome) = handle_callback_connection(stream, &state, &host).await {
                        let _ = tx.try_send(outcome);
                    }
                });
            }
        }
    };
    tasks.abort_all();
    outcome
}

fn validate_host_header(header_block: &str, expected_host: &str) -> bool {
    let mut matched = false;
    for line in header_block.lines().skip(1) {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("host") {
            if matched {
                // Reject duplicate Host headers.
                return false;
            }
            if !value.trim().eq_ignore_ascii_case(expected_host) {
                return false;
            }
            matched = true;
        }
    }
    matched
}

async fn handle_callback_connection(
    mut stream: tokio::net::TcpStream,
    expected_state: &str,
    expected_host: &str,
) -> Option<CallbackOutcome> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let mut header_complete = false;
    let read_result = tokio::time::timeout(CALLBACK_CONN_TIMEOUT, async {
        loop {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            let remaining = MAX_CALLBACK_REQUEST_BYTES.saturating_sub(buf.len());
            let take = n.min(remaining);
            buf.extend_from_slice(&chunk[..take]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                header_complete = true;
                break;
            }
            if buf.len() >= MAX_CALLBACK_REQUEST_BYTES {
                break;
            }
        }
        Ok::<(), std::io::Error>(())
    })
    .await;

    if !matches!(read_result, Ok(Ok(()))) || buf.is_empty() {
        let _ = write_static_html(&mut stream, "400 Bad Request", HTML_ERROR).await;
        return None;
    }

    if !header_complete {
        let status = if buf.len() >= MAX_CALLBACK_REQUEST_BYTES {
            "431 Request Header Fields Too Large"
        } else {
            "400 Bad Request"
        };
        let _ = write_static_html(&mut stream, status, HTML_ERROR).await;
        return None;
    }

    let header_end = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or(buf.len());
    let request = String::from_utf8_lossy(&buf[..header_end]);

    if !validate_host_header(&request, expected_host) {
        let _ = write_static_html(&mut stream, "400 Bad Request", HTML_ERROR).await;
        return None;
    }

    let first_line = request.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");

    if method != "GET" {
        let _ = write_static_html(&mut stream, "405 Method Not Allowed", HTML_ERROR).await;
        return None;
    }

    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (target, ""),
    };

    // Strict `/callback` path check; ignore browser probes such as `/favicon.ico`.
    if path != "/callback" {
        let _ = write_static_html(&mut stream, "404 Not Found", HTML_NOT_FOUND).await;
        return None;
    }

    let mut state: Option<String> = None;
    let mut code: Option<String> = None;
    let mut error: Option<String> = None;
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        match k.as_ref() {
            "state" => state = Some(v.into_owned()),
            "code" => code = Some(v.into_owned()),
            "error" => error = Some(v.into_owned()),
            _ => {}
        }
    }

    // Constant-time state check. Reject mismatches without ending the session
    // so a stray or hostile request cannot DoS an active sign-in.
    let state_ok = state
        .as_deref()
        .is_some_and(|s| constant_time_eq(expected_state, s));
    if !state_ok {
        let _ = write_static_html(&mut stream, "400 Bad Request", HTML_ERROR).await;
        return None;
    }

    if error.is_some() {
        let _ = write_static_html(&mut stream, "400 Bad Request", HTML_ERROR).await;
        return Some(CallbackOutcome::Denied);
    }

    let Some(code) = code.filter(|c| !c.trim().is_empty()) else {
        let _ = write_static_html(&mut stream, "400 Bad Request", HTML_ERROR).await;
        return None;
    };

    let _ = write_static_html(&mut stream, "200 OK", HTML_SUCCESS).await;
    Some(CallbackOutcome::Code(code))
}

async fn write_static_html(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    body: &str,
) -> std::io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Cache-Control: no-store\r\n\
         Content-Security-Policy: default-src 'none'\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n\
         {body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}

#[derive(Deserialize)]
struct TokenResponse {
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    access_token: Option<String>,
}

async fn exchange_code_for_token(
    console_base_url: &str,
    allow_loopback_http: bool,
    code: &str,
    redirect_uri: &str,
    code_verifier: &SecretString,
) -> CommandResult<SecretString> {
    let token_url = validate_console_base(console_base_url, allow_loopback_http)?;

    let form_body = Zeroizing::new(
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "authorization_code")
            .append_pair("client_id", CLIENT_ID)
            .append_pair("code", code)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("code_verifier", code_verifier.expose())
            .finish(),
    );

    let req = if allow_loopback_http {
        let client = LoopbackClient::new(USER_AGENT)
            .map_err(|e| CommandError::new("oauth_http", e.to_string()))?;
        client
            .post(token_url)
            .map_err(|e| CommandError::new("egress_refused", e.to_string()))?
    } else {
        let client = EgressClient::new(USER_AGENT)
            .map_err(|e| CommandError::new("oauth_http", e.to_string()))?;
        client
            .post(token_url)
            .map_err(|e| CommandError::new("egress_refused", e.to_string()))?
    };

    let mut resp = req
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept", "application/json")
        .body(form_body.as_bytes().to_vec())
        .send()
        .await
        .map_err(|_| {
            CommandError::new(
                "oauth_network",
                "Cannot reach Texas Inference Console to complete sign-in.",
            )
        })?;
    drop(form_body);

    let status = resp.status();
    if !status.is_success() {
        // Status-only error: never reflect raw upstream body bytes.
        return Err(CommandError::new(
            "oauth_token",
            format!(
                "Texas Inference Console rejected sign-in (HTTP {}).",
                status.as_u16()
            ),
        ));
    }

    if let Some(len) = resp.content_length()
        && len as usize > MAX_TOKEN_RESPONSE_BYTES
    {
        return Err(CommandError::new(
            "oauth_token",
            "OAuth token response exceeded size limit.",
        ));
    }

    let mut body = Zeroizing::new(Vec::new());
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|_| CommandError::new("oauth_network", "Failed reading OAuth token response."))?
    {
        if body.len().saturating_add(chunk.len()) > MAX_TOKEN_RESPONSE_BYTES {
            return Err(CommandError::new(
                "oauth_token",
                "OAuth token response exceeded size limit.",
            ));
        }
        body.extend_from_slice(&chunk);
    }

    let parsed: TokenResponse = serde_json::from_slice(&body)
        .map_err(|_| CommandError::new("oauth_token", "Invalid JSON from OAuth token endpoint."))?;
    let token = parsed
        .api_key
        .or(parsed.access_token)
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .ok_or_else(|| {
            CommandError::new(
                "oauth_token",
                "OAuth token response did not include an API token.",
            )
        })?;
    let bearer_header = Zeroizing::new(format!("Bearer {token}"));
    if reqwest::header::HeaderValue::from_str(&bearer_header).is_err() {
        return Err(CommandError::new(
            "oauth_token",
            "OAuth token contains invalid header characters.",
        ));
    }
    Ok(SecretString::new(token))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::post;
    use axum::{Json, Router};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    #[test]
    fn pkce_s256_matches_rfc7636_vector_and_state_is_32_bytes_b64url() {
        // RFC 7636 Appendix B test vector.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let expected = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert_eq!(pkce_s256_challenge(verifier), expected);

        let s1 = generate_random_b64url(32).unwrap();
        let s2 = generate_random_b64url(32).unwrap();
        assert_eq!(s1.len(), 43);
        assert_ne!(s1, s2);
        assert!(constant_time_eq(&s1, &s1));
        assert!(!constant_time_eq(&s1, &s2));
        assert!(!constant_time_eq(&s1, "short"));
    }

    #[test]
    fn production_console_url_enforces_https_allowlist() {
        assert!(validate_console_base(DEFAULT_CONSOLE_BASE_URL, false).is_ok());
        assert!(validate_console_base("http://console.texasinference.ai", false).is_err());
        assert!(validate_console_base("https://evil.example", false).is_err());
        assert!(validate_console_base("http://127.0.0.1:9999", false).is_err());
    }

    async fn raw_http_get(port: u16, target: &str) -> String {
        let mut conn = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
        conn.write_all(req.as_bytes()).await.unwrap();
        let mut resp = Vec::new();
        conn.read_to_end(&mut resp).await.unwrap();
        String::from_utf8_lossy(&resp).into_owned()
    }

    #[tokio::test]
    async fn full_pkce_loopback_round_trip_validates_state_headers_and_keychain_only() {
        // Mock Console `/oauth/token` server on loopback.
        let seen_verifier = Arc::new(Mutex::new(String::new()));
        let seen_clone = seen_verifier.clone();
        let app = Router::new().route(
            "/oauth/token",
            post(move |body: String| {
                let seen_clone = seen_clone.clone();
                async move {
                    let mut code = String::new();
                    let mut verifier = String::new();
                    for (k, v) in url::form_urlencoded::parse(body.as_bytes()) {
                        if k == "code" {
                            code = v.into_owned();
                        } else if k == "code_verifier" {
                            verifier = v.into_owned();
                        }
                    }
                    *crate::lock(&seen_clone) = verifier;
                    assert_eq!(code, "auth-code-xyz");
                    Json(serde_json::json!({ "api_key": "ti_oauth_live_token_999" }))
                }
            }),
        );
        let token_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let token_port = token_listener.local_addr().unwrap().port();
        let token_server = tokio::spawn(async move {
            axum::serve(token_listener, app).await.unwrap();
        });

        let manager = OAuthManager::default();
        let console_base = format!("http://127.0.0.1:{token_port}");
        let (session_id, authorize_url, _expires) = manager
            .start_with_options(&console_base, Duration::from_secs(30), true)
            .await
            .unwrap();

        let parsed = Url::parse(&authorize_url).unwrap();
        let mut state = String::new();
        let mut redirect_uri = String::new();
        let mut challenge = String::new();
        for (k, v) in parsed.query_pairs() {
            match k.as_ref() {
                "state" => state = v.into_owned(),
                "redirect_uri" => redirect_uri = v.into_owned(),
                "code_challenge" => challenge = v.into_owned(),
                _ => {}
            }
        }
        let callback_port = Url::parse(&redirect_uri).unwrap().port().unwrap();

        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(dir.path().join("app"), dir.path().join("logs"));
        let secrets = Arc::new(crate::keychain::MemoryStore::default());

        let complete_manager = manager.clone();
        let complete_paths = paths.clone();
        let complete_secrets = secrets.clone();
        let complete_sid = session_id.clone();
        let complete_task = tokio::spawn(async move {
            complete_manager
                .complete(&complete_sid, &complete_paths, complete_secrets)
                .await
        });

        // 1. Non-/callback path returns 404 and keeps listener alive.
        let r404 = raw_http_get(callback_port, "/favicon.ico").await;
        assert!(r404.starts_with("HTTP/1.1 404"), "{r404}");
        assert!(r404.contains("X-Content-Type-Options: nosniff"));

        // 2. Wrong state with XSS attempt returns 400 with zero reflected input and keeps listener alive.
        let r400 = raw_http_get(
            callback_port,
            "/callback?code=bad&state=%3Cscript%3Ealert(1)%3C/script%3E",
        )
        .await;
        assert!(r400.starts_with("HTTP/1.1 400"), "{r400}");
        assert!(!r400.contains("alert(1)"));
        assert!(r400.contains("Content-Type: text/html; charset=utf-8"));
        assert!(r400.contains("X-Content-Type-Options: nosniff"));

        // 3. Valid state + code succeeds with static safe HTML.
        let r200 = raw_http_get(
            callback_port,
            &format!("/callback?code=auth-code-xyz&state={state}"),
        )
        .await;
        assert!(r200.starts_with("HTTP/1.1 200 OK"), "{r200}");
        assert!(r200.contains("Content-Type: text/html; charset=utf-8"));
        assert!(r200.contains("X-Content-Type-Options: nosniff"));
        assert!(!r200.contains("auth-code-xyz"));

        let res = complete_task.await.unwrap().unwrap();
        assert!(res.signed_in);

        // Verify PKCE verifier matched the S256 challenge sent in authorize_url.
        let verifier_used = crate::lock(&seen_verifier).clone();
        assert_eq!(pkce_s256_challenge(&verifier_used), challenge);

        // Verify token stored strictly in OS keychain, never on disk.
        assert_eq!(
            secrets.get(&Account::ApiKey).unwrap().expose(),
            "ti_oauth_live_token_999"
        );
        assert!(!paths.settings().exists());

        // Listener is single-use and closed after completion.
        assert!(
            TcpStream::connect(("127.0.0.1", callback_port))
                .await
                .is_err()
        );

        token_server.abort();
    }

    #[tokio::test]
    async fn callback_listener_times_out_cleanly_at_ttl() {
        let manager = OAuthManager::default();
        let (sid, _url, _exp) = manager
            .start_with_options("http://127.0.0.1:1", Duration::from_millis(80), true)
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(dir.path().join("app"), dir.path().join("logs"));
        let secrets = Arc::new(crate::keychain::MemoryStore::default());
        let err = manager.complete(&sid, &paths, secrets).await.unwrap_err();
        assert_eq!(err.code, "oauth_timeout");
    }

    async fn raw_http_send(port: u16, raw_request: &[u8]) -> String {
        let mut conn = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let _ = conn.write_all(raw_request).await;
        let mut resp = Vec::new();
        let mut buf = [0u8; 1024];
        loop {
            match conn.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => resp.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset && !resp.is_empty() => {
                    break;
                }
                Err(e) => panic!("unexpected read error: {e}"),
            }
        }
        String::from_utf8_lossy(&resp).into_owned()
    }

    #[tokio::test]
    async fn idle_preconnect_bad_host_and_oversized_header_do_not_stall_or_bypass_callback() {
        let app = Router::new().route(
            "/oauth/token",
            post(|| async { Json(serde_json::json!({ "api_key": "ti_concurrent_ok" })) }),
        );
        let token_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let token_port = token_listener.local_addr().unwrap().port();
        let token_server = tokio::spawn(async move {
            axum::serve(token_listener, app).await.unwrap();
        });

        let manager = OAuthManager::default();
        let console_base = format!("http://127.0.0.1:{token_port}");
        let (session_id, authorize_url, _exp) = manager
            .start_with_options(&console_base, Duration::from_secs(15), true)
            .await
            .unwrap();

        let parsed = Url::parse(&authorize_url).unwrap();
        let mut state = String::new();
        let mut redirect_uri = String::new();
        for (k, v) in parsed.query_pairs() {
            if k == "state" {
                state = v.into_owned();
            } else if k == "redirect_uri" {
                redirect_uri = v.into_owned();
            }
        }
        let callback_port = Url::parse(&redirect_uri).unwrap().port().unwrap();

        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(dir.path().join("app"), dir.path().join("logs"));
        let secrets = Arc::new(crate::keychain::MemoryStore::default());

        let complete_manager = manager.clone();
        let complete_paths = paths.clone();
        let complete_secrets = secrets.clone();
        let complete_sid = session_id.clone();
        let complete_task = tokio::spawn(async move {
            complete_manager
                .complete(&complete_sid, &complete_paths, complete_secrets)
                .await
        });

        // 1. Open an idle slowloris / Chrome preconnect socket that sends nothing.
        let _idle_socket = TcpStream::connect(("127.0.0.1", callback_port))
            .await
            .unwrap();

        // 2. Mismatched Host header is rejected with 400 Bad Request immediately.
        let bad_host_req =
            format!("GET /callback?code=c1&state={state} HTTP/1.1\r\nHost: evil.example\r\n\r\n");
        let r_bad_host = tokio::time::timeout(
            Duration::from_secs(2),
            raw_http_send(callback_port, bad_host_req.as_bytes()),
        )
        .await
        .expect("bad host request stalled behind idle socket");
        assert!(r_bad_host.starts_with("HTTP/1.1 400"), "{r_bad_host}");

        // 3. Missing Host header is rejected with 400 Bad Request immediately.
        let no_host_req = format!("GET /callback?code=c1&state={state} HTTP/1.1\r\n\r\n");
        let r_no_host = tokio::time::timeout(
            Duration::from_secs(2),
            raw_http_send(callback_port, no_host_req.as_bytes()),
        )
        .await
        .expect("missing host request stalled behind idle socket");
        assert!(r_no_host.starts_with("HTTP/1.1 400"), "{r_no_host}");

        // 4. Truncated >8 KiB header without CRLFCRLF is rejected with 431.
        let mut huge = format!(
            "GET /callback?code=c1&state={state} HTTP/1.1\r\nHost: 127.0.0.1:{callback_port}\r\nX-Pad: "
        )
        .into_bytes();
        huge.resize(MAX_CALLBACK_REQUEST_BYTES + 256, b'a');
        let r_huge =
            tokio::time::timeout(Duration::from_secs(2), raw_http_send(callback_port, &huge))
                .await
                .expect("oversized header request stalled behind idle socket");
        assert!(r_huge.starts_with("HTTP/1.1 431"), "{r_huge}");

        // 5. Valid callback still completes promptly (< 2s) despite the idle socket.
        let r_ok = tokio::time::timeout(
            Duration::from_secs(2),
            raw_http_get(callback_port, &format!("/callback?code=good&state={state}")),
        )
        .await
        .expect("valid callback stalled behind idle socket");
        assert!(r_ok.starts_with("HTTP/1.1 200 OK"), "{r_ok}");

        let res = complete_task.await.unwrap().unwrap();
        assert!(res.signed_in);
        assert_eq!(
            secrets.get(&Account::ApiKey).unwrap().expose(),
            "ti_concurrent_ok"
        );
        token_server.abort();
    }

    #[tokio::test]
    async fn token_exchange_rejects_crlf_injection_in_token() {
        let app = Router::new().route(
            "/oauth/token",
            post(|| async { Json(serde_json::json!({ "api_key": "ti_bad\r\nX-Injected: 1" })) }),
        );
        let token_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let token_port = token_listener.local_addr().unwrap().port();
        let token_server = tokio::spawn(async move {
            axum::serve(token_listener, app).await.unwrap();
        });

        let manager = OAuthManager::default();
        let console_base = format!("http://127.0.0.1:{token_port}");
        let (session_id, authorize_url, _exp) = manager
            .start_with_options(&console_base, Duration::from_secs(15), true)
            .await
            .unwrap();

        let parsed = Url::parse(&authorize_url).unwrap();
        let mut state = String::new();
        let mut redirect_uri = String::new();
        for (k, v) in parsed.query_pairs() {
            if k == "state" {
                state = v.into_owned();
            } else if k == "redirect_uri" {
                redirect_uri = v.into_owned();
            }
        }
        let callback_port = Url::parse(&redirect_uri).unwrap().port().unwrap();

        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(dir.path().join("app"), dir.path().join("logs"));
        let secrets = Arc::new(crate::keychain::MemoryStore::default());

        let complete_manager = manager.clone();
        let complete_paths = paths.clone();
        let complete_secrets = secrets.clone();
        let complete_sid = session_id.clone();
        let complete_task = tokio::spawn(async move {
            complete_manager
                .complete(&complete_sid, &complete_paths, complete_secrets)
                .await
        });

        let r_ok = raw_http_get(callback_port, &format!("/callback?code=ok&state={state}")).await;
        assert!(r_ok.starts_with("HTTP/1.1 200 OK"), "{r_ok}");

        let err = complete_task.await.unwrap().unwrap_err();
        assert_eq!(err.code, "oauth_token");
        assert!(secrets.get(&Account::ApiKey).is_err());
        token_server.abort();
    }
}
