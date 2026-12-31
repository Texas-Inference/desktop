//! The loopback model proxy (spec 6.4, BE-7). `ti-agent` sends its model
//! calls here with a per-launch token. The proxy checks the peer process and
//! the request, swaps the token for the API key inside the transport, and
//! streams the answer back. No key reaches the harness, the logs, or the UI.

use std::collections::{BTreeSet, VecDeque};
use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, RwLock};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::{any, get, post};
use base64::Engine;
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use hyper_util::rt::TokioIo;
use hyper_util::service::TowerToHyperService;
use serde_json::Value;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::egress::peer::{AgentPid, PeerLookup, SystemPeerLookup};
use crate::events::{CoreEvent, EventSink};
use crate::quota_governor::{QuotaError, QuotaGovernor, QuotaRequest, SlotGrant, SlotPermit};
use crate::secret::{SecretString, ct_eq, random_token};
use crate::transport::{InferenceTransport, TransportError, UpstreamResponse};

/// Server-side session policy bound to a per-session bearer token inside
/// `ModelProxy` (RFC-1 L1). Interactive tokens and untrusted requests always
/// receive `SessionPolicy::default()` (all `false`); `ti-agent` cannot spoof
/// autonomous mode, local eligibility, or pay-per-token opt-in via HTTP headers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionPolicy {
    pub is_autonomous: bool,
    pub local_eligible: bool,
    pub allow_pay_per_token: bool,
}

/// Largest request body (the transport's limit).
pub const MAX_BODY: usize = crate::transport::pooled::MAX_REQUEST_BODY;
/// Non-2xx bodies are buffered and scrubbed up to this size.
pub const ERROR_BODY_LIMIT: usize = 64 * 1024;
/// Spend guard: this many upstream chat requests ...
pub const SPEND_LIMIT: usize = 150;
/// ... within this window pause the agent.
pub const SPEND_WINDOW: Duration = Duration::from_secs(600);

/// Zeroizing 2-byte prefix index over `Scrubber::forms` (all forms have
/// length >= 8). Every secret-derived bit is zeroized on drop.
struct ScrubIndex {
    prefix_bits: zeroize::Zeroizing<Box<[u64]>>,
    /// Packed `((prefix_u16 as u64) << 32) | (form_idx as u64)`, sorted
    /// ascending so within each prefix bucket `form_idx` is ascending
    /// (longest form first).
    entries: zeroize::Zeroizing<Vec<u64>>,
}

impl ScrubIndex {
    fn build(forms: &[Vec<u8>]) -> Option<Self> {
        if forms.is_empty() {
            return None;
        }
        let mut prefix_bits = zeroize::Zeroizing::new(vec![0u64; 1024].into_boxed_slice());
        let mut entries = zeroize::Zeroizing::new(Vec::with_capacity(forms.len()));
        for (idx, form) in forms.iter().enumerate() {
            if form.len() < 8 {
                continue;
            }
            let idx_u32 = u32::try_from(idx).ok()?;
            let prefix = ((form[0] as usize) << 8) | (form[1] as usize);
            prefix_bits[prefix >> 6] |= 1u64 << (prefix & 63);
            entries.push(((prefix as u64) << 32) | (idx_u32 as u64));
        }
        if entries.is_empty() {
            return None;
        }
        entries.sort_unstable();
        Some(Self {
            prefix_bits,
            entries,
        })
    }

    #[inline]
    fn has_prefix(&self, prefix: u16) -> bool {
        let p = prefix as usize;
        (self.prefix_bits[p >> 6] & (1u64 << (p & 63))) != 0
    }

    #[inline]
    fn longest_match_len(&self, forms: &[Vec<u8>], tail: &[u8], prefix: u16) -> Option<usize> {
        let key = u64::from(prefix) << 32;
        let start = self.entries.partition_point(|&e| e < key);
        for &entry in &self.entries[start..] {
            if (entry >> 32) != u64::from(prefix) {
                break;
            }
            let form = &forms[(entry & 0xffff_ffff) as usize];
            if tail.starts_with(form) {
                return Some(form.len());
            }
        }
        None
    }
}

/// Removes the API key and its base64 forms from upstream error bodies.
#[derive(Clone)]
pub struct Scrubber {
    forms: Arc<zeroize::Zeroizing<Vec<Vec<u8>>>>,
    index: Option<Arc<ScrubIndex>>,
}

const REDACTED: &[u8] = b"[redacted]";

fn secret_forms(raw: &[u8]) -> Vec<Vec<u8>> {
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
    use std::fmt::Write as _;
    let mut forms = vec![raw.to_vec()];
    let mut lower = String::new();
    let mut upper = String::new();
    let mut json_lower = String::new();
    let mut json_upper = String::new();
    for b in raw {
        let _ = write!(lower, "{b:02x}");
        let _ = write!(upper, "{b:02X}");
        let _ = write!(json_lower, "\\u{:04x}", *b as u32);
        let _ = write!(json_upper, "\\u{:04X}", *b as u32);
    }
    forms.extend([lower, upper, json_lower, json_upper].map(String::into_bytes));
    for offset in 0..3usize {
        let mut shifted = vec![0u8; offset];
        shifted.extend_from_slice(raw);
        let total = shifted.len();
        // Characters from the first group mix in the bytes before the key,
        // and the last partial group mixes in the bytes after it.
        let start = if offset == 0 { 0 } else { 4 };
        let end = (total / 3) * 4;
        for engine in [&STANDARD, &STANDARD_NO_PAD, &URL_SAFE, &URL_SAFE_NO_PAD] {
            let encoded = engine.encode(&shifted).into_bytes();
            if end > start {
                forms.push(encoded[start..end].to_vec());
            }
            if offset == 0 {
                forms.push(encoded);
            }
        }
    }
    forms
}

impl Scrubber {
    pub fn new(key: &SecretString) -> Self {
        Self::from_secrets(std::slice::from_ref(key))
    }

    fn from_forms(mut forms: Vec<Vec<u8>>) -> Self {
        forms.retain(|f| f.len() >= 8);
        forms.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        forms.dedup();
        let index = ScrubIndex::build(&forms).map(Arc::new);
        Self {
            forms: Arc::new(zeroize::Zeroizing::new(forms)),
            index,
        }
    }

    /// Every form of every secret: raw bytes, lower and upper hex, JSON
    /// `\uXXXX` escapes, and the stable core of the base64 encoding at byte
    /// offsets 0, 1, and 2 in the standard and URL-safe alphabets, with and
    /// without padding, so a key inside a larger base64 blob (for example
    /// `base64("Bearer <key>")`) is found wherever it starts.
    pub fn from_secrets(secrets: &[SecretString]) -> Self {
        let mut forms: Vec<Vec<u8>> = Vec::new();
        for secret in secrets {
            forms.extend(secret_forms(secret.expose().as_bytes()));
        }
        Self::from_forms(forms)
    }

    /// This scrubber plus any additional secrets, avoiding a throwaway index
    /// build when `extra` is empty or yields no `>= 8`-byte forms.
    pub fn with_extra_secrets(&self, extra: &[SecretString]) -> Scrubber {
        if extra.is_empty() {
            return self.clone();
        }
        let mut extra_forms: Vec<Vec<u8>> = Vec::new();
        for secret in extra {
            extra_forms.extend(secret_forms(secret.expose().as_bytes()));
        }
        extra_forms.retain(|f| f.len() >= 8);
        if extra_forms.is_empty() {
            return self.clone();
        }
        if self.forms.is_empty() {
            return Self::from_forms(extra_forms);
        }
        let mut forms: Vec<Vec<u8>> = Vec::with_capacity(self.forms.len() + extra_forms.len());
        forms.extend(self.forms.iter().cloned());
        forms.extend(extra_forms);
        Self::from_forms(forms)
    }

    fn longest(&self) -> usize {
        self.forms.iter().map(Vec::len).max().unwrap_or(0)
    }

    /// Replaces every form (merging overlapping or adjacent matches in a
    /// single pass), then cuts to `limit`, then redacts a cut-off start of a
    /// form at the very end.
    pub fn scrub(&self, body: &[u8], limit: usize) -> Vec<u8> {
        if ti_break!("model-proxy-skip-scrub") || self.forms.is_empty() {
            return body[..body.len().min(limit)].to_vec();
        }
        let mut out = if let Some(index) = &self.index {
            let mut out = Vec::with_capacity(body.len());
            let mut copy_start = 0usize;
            let mut active: Option<(usize, usize)> = None;
            let last_start = body.len().saturating_sub(8);
            if body.len() >= 8 {
                for i in 0..=last_start {
                    let prefix = u16::from_be_bytes([body[i], body[i + 1]]);
                    if !index.has_prefix(prefix) {
                        continue;
                    }
                    if let Some(len) = index.longest_match_len(&self.forms, &body[i..], prefix) {
                        let match_end = i + len;
                        match active {
                            Some((s, e)) if i <= e => {
                                active = Some((s, e.max(match_end)));
                            }
                            Some((s, e)) => {
                                out.extend_from_slice(&body[copy_start..s]);
                                out.extend_from_slice(REDACTED);
                                copy_start = e;
                                active = Some((i, match_end));
                            }
                            None => {
                                active = Some((i, match_end));
                            }
                        }
                    }
                }
            }
            if let Some((s, e)) = active {
                out.extend_from_slice(&body[copy_start..s]);
                out.extend_from_slice(REDACTED);
                copy_start = e;
            }
            out.extend_from_slice(&body[copy_start..]);
            out
        } else {
            let mut out = body.to_vec();
            for form in self.forms.iter() {
                out = replace_all(&out, form, REDACTED);
            }
            out
        };
        out.truncate(limit);
        let mut best_prefix = 0usize;
        for form in self.forms.iter() {
            let max = form.len().min(out.len());
            let end = if ti_break!("model-proxy-scrub-prefix-offbyone") {
                max
            } else {
                max.saturating_add(1)
            };
            if let Some(len) = (8..end).rev().find(|&len| out.ends_with(&form[..len])) {
                best_prefix = best_prefix.max(len);
            }
        }
        if best_prefix >= 8 {
            out.truncate(out.len() - best_prefix);
            out.extend_from_slice(REDACTED);
        }
        out
    }
}

fn replace_all(haystack: &[u8], needle: &[u8], with: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(haystack.len());
    let mut i = 0;
    while i < haystack.len() {
        if haystack[i..].starts_with(needle) {
            out.extend_from_slice(with);
            i += needle.len();
        } else {
            out.push(haystack[i]);
            i += 1;
        }
    }
    out
}

/// The user's answer to `spend_pause`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpendAnswer {
    /// Allows another 150 requests.
    Continue,
    /// Held requests get 429.
    StopAll,
}

struct SpendState {
    times: VecDeque<Instant>,
    allowance: usize,
    paused: bool,
}

/// Counts upstream chat requests in a sliding window and holds new ones
/// once the allowance is used up, until the user answers.
pub struct SpendGuard {
    limit: usize,
    window: Duration,
    state: Mutex<SpendState>,
    answers: watch::Sender<(u64, SpendAnswer)>,
}

enum Admit {
    Go,
    Hold { pause_started: Option<usize> },
}

impl SpendGuard {
    pub fn new(limit: usize, window: Duration) -> Self {
        Self {
            limit,
            window,
            state: Mutex::new(SpendState {
                times: VecDeque::new(),
                allowance: limit,
                paused: false,
            }),
            answers: watch::channel((0, SpendAnswer::Continue)).0,
        }
    }

    fn try_admit(&self, now: Instant) -> Admit {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        while state
            .times
            .front()
            .is_some_and(|t| now.duration_since(*t) >= self.window)
        {
            state.times.pop_front();
        }
        if !state.paused && state.times.len() < self.limit {
            state.allowance = self.limit;
        }
        if !state.paused && state.times.len() < state.allowance {
            state.times.push_back(now);
            return Admit::Go;
        }
        let pause_started = (!state.paused).then(|| {
            state.paused = true;
            state.times.len()
        });
        Admit::Hold { pause_started }
    }

    /// Waits until the request may go. `false` means Stop all.
    async fn admit(&self, events: &dyn EventSink) -> bool {
        loop {
            let mut answers = self.answers.subscribe();
            let generation = answers.borrow_and_update().0;
            match self.try_admit(Instant::now()) {
                Admit::Go => return true,
                Admit::Hold { pause_started } => {
                    if let Some(requests) = pause_started {
                        events.emit(CoreEvent::SpendPause {
                            requests: requests as u32,
                            window: self.window.as_secs() as u32,
                        });
                    }
                }
            }
            loop {
                if answers.changed().await.is_err() {
                    return false;
                }
                let (now_generation, answer) = *answers.borrow_and_update();
                if now_generation != generation {
                    if answer == SpendAnswer::StopAll {
                        return false;
                    }
                    break;
                }
            }
        }
    }

    pub fn is_paused(&self) -> bool {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).paused
    }

    pub fn answer(&self, answer: SpendAnswer) {
        {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if !state.paused {
                return;
            }
            state.paused = false;
            state.allowance = match answer {
                SpendAnswer::Continue => state.times.len() + self.limit,
                SpendAnswer::StopAll => state.times.len(),
            };
        }
        self.answers.send_modify(|(generation, last)| {
            *generation += 1;
            *last = answer;
        });
    }
}

pub struct ModelProxyOptions {
    pub transport: Arc<dyn InferenceTransport>,
    pub local_transport: Option<Arc<dyn InferenceTransport>>,
    pub quota_governor: Option<Arc<QuotaGovernor>>,
    pub agent: AgentPid,
    pub peer_lookup: Arc<dyn PeerLookup>,
    pub events: Arc<dyn EventSink>,
    pub scrubber: Scrubber,
    pub spend_limit: usize,
    pub spend_window: Duration,
}

impl ModelProxyOptions {
    /// Production defaults. `api_key` only feeds the error body scrubber.
    pub fn new(
        transport: Arc<dyn InferenceTransport>,
        agent: AgentPid,
        events: Arc<dyn EventSink>,
        api_key: &SecretString,
    ) -> Self {
        Self {
            transport,
            local_transport: None,
            quota_governor: None,
            agent,
            peer_lookup: Arc::new(SystemPeerLookup),
            events,
            scrubber: Scrubber::new(api_key),
            spend_limit: SPEND_LIMIT,
            spend_window: SPEND_WINDOW,
        }
    }
}

struct Shared {
    transport: Arc<dyn InferenceTransport>,
    local_transport: RwLock<Option<Arc<dyn InferenceTransport>>>,
    quota_governor: Option<Arc<QuotaGovernor>>,
    agent: AgentPid,
    peer_lookup: Arc<dyn PeerLookup>,
    events: Arc<dyn EventSink>,
    scrubber: Scrubber,
    token: RwLock<Option<zeroize::Zeroizing<String>>>,
    session_tokens: RwLock<Vec<(zeroize::Zeroizing<String>, SessionPolicy)>>,
    models: RwLock<BTreeSet<String>>,
    local_models: RwLock<BTreeSet<String>>,
    spend: SpendGuard,
    last_foreign_event: Mutex<Option<Instant>>,
}

impl Shared {
    /// The configured scrubber plus the transport's current secrets.
    fn scrubber_now(&self) -> Scrubber {
        self.scrubber
            .with_extra_secrets(&self.transport.scrub_secrets())
    }

    /// At most one `model_proxy_foreign_peer` event per interval, so a
    /// process that opens connections in a loop cannot flood the UI.
    fn foreign_event_due(&self) -> bool {
        let mut last = self
            .last_foreign_event
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let now = Instant::now();
        if last.is_some_and(|t| now.duration_since(t) < FOREIGN_EVENT_INTERVAL) {
            return false;
        }
        *last = Some(now);
        true
    }
}

/// Shortest gap between two `model_proxy_foreign_peer` events.
pub const FOREIGN_EVENT_INTERVAL: Duration = Duration::from_secs(10);

/// Delay before the next `accept` after `failures` errors in a row
/// (for example when the process is out of file descriptors).
pub(crate) fn accept_backoff(failures: u32) -> Duration {
    Duration::from_millis(10u64.saturating_mul(1u64 << failures.min(7)).min(1000))
}

pub struct ModelProxy {
    addr: SocketAddr,
    shared: Arc<Shared>,
    task: tokio::task::JoinHandle<()>,
}

impl ModelProxy {
    /// Binds `127.0.0.1:0` and serves until dropped.
    pub async fn start(options: ModelProxyOptions) -> io::Result<Self> {
        let listener = crate::net::bind_loopback(crate::net::LOOPBACK)?;
        let addr = listener.local_addr()?;
        let shared = Arc::new(Shared {
            transport: options.transport,
            local_transport: RwLock::new(options.local_transport),
            quota_governor: options.quota_governor,
            agent: options.agent,
            peer_lookup: options.peer_lookup,
            events: options.events,
            scrubber: options.scrubber,
            token: RwLock::new(None),
            session_tokens: RwLock::new(Vec::new()),
            models: RwLock::new(BTreeSet::new()),
            local_models: RwLock::new(BTreeSet::new()),
            spend: SpendGuard::new(options.spend_limit, options.spend_window),
            last_foreign_event: Mutex::new(None),
        });
        let router = router(shared.clone());
        let accept_shared = shared.clone();
        let task = tokio::spawn(async move {
            let mut failures = 0u32;
            loop {
                let (stream, client) = match listener.accept().await {
                    Ok(accepted) => {
                        failures = 0;
                        accepted
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "model proxy accept failed");
                        tokio::time::sleep(accept_backoff(failures)).await;
                        failures = failures.saturating_add(1);
                        continue;
                    }
                };
                let shared = accept_shared.clone();
                let router = router.clone();
                tokio::spawn(async move {
                    serve_connection(shared, router, stream, client, addr).await;
                });
            }
        });
        Ok(Self { addr, shared, task })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Makes a new token for a harness start (32 random bytes, base64url).
    /// The old token stops working at once. The caller writes the token to
    /// the bootstrap pipe and nowhere else.
    pub fn rotate_token(&self) -> SecretString {
        let token = random_token(32);
        *self.shared.token.write().unwrap_or_else(|p| p.into_inner()) =
            Some(zeroize::Zeroizing::new(token.expose().to_string()));
        token
    }

    /// The token now in force, for the user terminal's env rule (spec
    /// 6.16: no variable may carry it). Never logged or sent anywhere.
    pub fn current_token(&self) -> Option<SecretString> {
        self.shared
            .token
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map(|t| SecretString::new(t.as_str().to_string()))
    }

    /// No token is valid (harness stopped). Revokes both the primary interactive
    /// token and all registered session tokens.
    pub fn revoke_token(&self) {
        *self.shared.token.write().unwrap_or_else(|p| p.into_inner()) = None;
        self.shared
            .session_tokens
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
    }

    /// Issues a per-session bearer token bound server-side to `policy`
    /// (for autonomous loop workers).
    pub fn issue_session_token(&self, policy: SessionPolicy) -> SecretString {
        let token = random_token(32);
        self.shared
            .session_tokens
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .push((zeroize::Zeroizing::new(token.expose().to_string()), policy));
        token
    }

    /// Revokes a previously issued session token.
    pub fn revoke_session_token(&self, token: &SecretString) {
        let needle = token.expose().as_bytes();
        self.shared
            .session_tokens
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|(stored, _)| !ct_eq(stored.as_bytes(), needle));
    }

    /// The models a chat request may name (the selected frontier model).
    pub fn set_allowed_models<I: IntoIterator<Item = String>>(&self, models: I) {
        *self
            .shared
            .models
            .write()
            .unwrap_or_else(|p| p.into_inner()) = models.into_iter().collect();
    }

    /// Separate allowlist for local loopback models (RFC-1 L1).
    pub fn set_local_allowed_models<I: IntoIterator<Item = String>>(&self, models: I) {
        *self
            .shared
            .local_models
            .write()
            .unwrap_or_else(|p| p.into_inner()) = models.into_iter().collect();
    }

    /// Configures or clears the local loopback transport (e.g. Ollama).
    pub fn set_local_transport(&self, transport: Option<Arc<dyn InferenceTransport>>) {
        *self
            .shared
            .local_transport
            .write()
            .unwrap_or_else(|p| p.into_inner()) = transport;
    }

    /// The `QuotaGovernor` attached to this proxy, if configured.
    pub fn quota_governor(&self) -> Option<Arc<QuotaGovernor>> {
        self.shared.quota_governor.clone()
    }

    /// A request from the core itself (the report narrative, spec 10.7).
    /// See `InProcess::chat`.
    pub async fn chat_in_process(
        &self,
        body: Bytes,
        limit: usize,
    ) -> Result<Bytes, InProcessError> {
        self.in_process().chat(body, limit).await
    }

    /// A handle for in-process requests that can move into a task.
    pub fn in_process(&self) -> InProcess {
        InProcess(self.shared.clone())
    }

    /// True while the spend guard is holding requests waiting for user input.
    pub fn is_spend_paused(&self) -> bool {
        self.shared.spend.is_paused()
    }

    /// `answer_spend_pause`.
    pub fn answer_spend_pause(&self, answer: SpendAnswer) {
        self.shared.spend.answer(answer);
    }
}

impl Drop for ModelProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve_connection(
    shared: Arc<Shared>,
    router: Router,
    stream: tokio::net::TcpStream,
    client: SocketAddr,
    server: SocketAddr,
) {
    let held = match shared.agent.get() {
        None => Ok(false),
        Some(pid) => {
            let lookup = shared.peer_lookup.clone();
            tokio::task::spawn_blocking(move || lookup.held_by(pid, client, server))
                .await
                .unwrap_or_else(|e| Err(io::Error::other(e)))
        }
    };
    let is_agent = match held {
        Ok(held) => held || ti_break!("model-proxy-skip-peer"),
        Err(err) => {
            // The lookup itself failed: refuse the connection.
            tracing::warn!(error = %err, "model proxy peer lookup failed, connection refused");
            return;
        }
    };
    let io = TokioIo::new(stream);
    let builder = hyper::server::conn::http1::Builder::new();
    if is_agent {
        let _ = builder
            .serve_connection(io, TowerToHyperService::new(router))
            .await;
    } else {
        if shared.foreign_event_due() {
            shared.events.emit(CoreEvent::error(
                "model_proxy_foreign_peer",
                "A process other than the agent tried to use the model connection. It was refused.",
            ));
        }
        tracing::warn!("model proxy refused a foreign peer");
        let service = hyper::service::service_fn(|_request| async {
            Ok::<_, Infallible>(error_response(
                StatusCode::FORBIDDEN,
                "model_proxy_foreign_peer",
                "connection is not from the agent",
            ))
        });
        let _ = builder.serve_connection(io, service).await;
    }
}

fn router(shared: Arc<Shared>) -> Router {
    Router::new()
        .route("/v1/chat/completions", post(chat).fallback(not_found))
        .route("/v1/models", get(models).fallback(not_found))
        .route("/v1/responses", any(responses))
        .fallback(not_found)
        .layer(axum::middleware::from_fn_with_state(
            shared.clone(),
            require_token,
        ))
        .with_state(shared)
}

fn error_response(status: StatusCode, code: &str, message: &str) -> Response {
    let body = serde_json::json!({
        "error": { "code": code, "message": message, "type": "texas_inference_proxy" }
    });
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("static response parts")
}

fn log_request(
    method: &str,
    path: &str,
    status: u16,
    started: Instant,
    request_bytes: usize,
    response_bytes: u64,
) {
    tracing::info!(
        method,
        path,
        status,
        duration_ms = started.elapsed().as_millis() as u64,
        request_bytes,
        response_bytes,
        "model proxy request"
    );
}

async fn require_token(
    State(shared): State<Arc<Shared>>,
    mut request: Request,
    next: Next,
) -> Response {
    let presented = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::as_bytes);
    let matched_policy: Option<SessionPolicy> = presented.and_then(|presented| {
        let primary_match = {
            let token = shared.token.read().unwrap_or_else(|p| p.into_inner());
            token
                .as_ref()
                .is_some_and(|token| ct_eq(token.as_bytes(), presented))
        };
        if primary_match {
            return Some(SessionPolicy::default());
        }
        let sessions = shared
            .session_tokens
            .read()
            .unwrap_or_else(|p| p.into_inner());
        let mut found = None;
        for (stored, policy) in sessions.iter() {
            if ct_eq(stored.as_bytes(), presented) {
                found = Some(*policy);
            }
        }
        found
    });
    let Some(policy) = matched_policy else {
        log_request(
            request.method().as_str(),
            request.uri().path(),
            401,
            Instant::now(),
            0,
            0,
        );
        return error_response(
            StatusCode::UNAUTHORIZED,
            "invalid_token",
            "missing or wrong token",
        );
    };
    request.extensions_mut().insert(policy);
    next.run(request).await
}

async fn not_found(request: Request) -> Response {
    log_request(
        request.method().as_str(),
        request.uri().path(),
        404,
        Instant::now(),
        0,
        0,
    );
    error_response(StatusCode::NOT_FOUND, "not_found", "unknown path")
}

async fn responses(State(shared): State<Arc<Shared>>, request: Request) -> Response {
    log_request(
        request.method().as_str(),
        request.uri().path(),
        404,
        Instant::now(),
        0,
        0,
    );
    shared.events.emit(CoreEvent::error(
        "responses_api_unsupported",
        "The agent asked for the Responses API, which Texas Inference does not support.",
    ));
    error_response(
        StatusCode::NOT_FOUND,
        "responses_api_unsupported",
        "use /v1/chat/completions",
    )
}

fn is_data_str(s: &str) -> bool {
    s.len() >= 5 && s.as_bytes()[..5].eq_ignore_ascii_case(b"data:")
}

fn is_data_url(value: &Value) -> bool {
    value.as_str().is_some_and(is_data_str)
}

/// True when the text starts (after leading whitespace) with a URL scheme
/// other than `data:`, or with `//` (a scheme-relative URL).
fn starts_with_remote_scheme(text: &str) -> bool {
    let trimmed = text.trim_start_matches(|c: char| c.is_whitespace() || c.is_control());
    let cleaned: String = trimmed
        .chars()
        .filter(|c| !matches!(c, '\t' | '\r' | '\n'))
        .collect();
    if cleaned.starts_with("//") || cleaned.starts_with("\\\\") {
        return true;
    }
    let Some(colon) = cleaned.find(':') else {
        return false;
    };
    let scheme = &cleaned[..colon];
    let mut chars = scheme.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    valid && !scheme.eq_ignore_ascii_case("data")
}

/// The generic rules for any value inside a content part: every key ending
/// in `url` (any case) holds a data URL or an object or array that passes
/// these rules, and no string starts with a non-data scheme.
fn value_refused(value: &Value) -> bool {
    match value {
        Value::String(s) => starts_with_remote_scheme(s),
        Value::Array(items) => items.iter().any(value_refused),
        Value::Object(map) => map.iter().any(|(key, inner)| entry_refused(key, inner)),
        _ => false,
    }
}

fn entry_refused(key: &str, inner: &Value) -> bool {
    let url_key = key.len() >= 3
        && key.is_char_boundary(key.len() - 3)
        && key[key.len() - 3..].eq_ignore_ascii_case("url");
    let bad_url = url_key
        && match inner {
            Value::String(s) => !is_data_str(s),
            Value::Object(_) | Value::Array(_) => false,
            _ => true,
        };
    bad_url || value_refused(inner)
}

/// Allowlist for one content part: `text`, `image_url` with a data URL, or
/// `input_audio` with inline data. Anything else is refused, including a
/// part with no `type`.
fn part_refused(part: &Value) -> bool {
    let Value::Object(map) = part else {
        return true;
    };
    let rest_refused = |skip: &str| {
        map.iter()
            .filter(|(key, _)| key.as_str() != skip && key.as_str() != "type")
            .any(|(key, inner)| entry_refused(key, inner))
    };
    match map.get("type").and_then(Value::as_str) {
        Some("text") => !map.get("text").is_some_and(Value::is_string) || rest_refused("text"),
        Some("image_url") => {
            let ok = match map.get("image_url") {
                Some(image @ Value::String(_)) => is_data_url(image),
                Some(Value::Object(inner)) => inner.get("url").is_some_and(is_data_url),
                _ => false,
            };
            !ok || rest_refused("")
        }
        Some("input_audio") => {
            let ok = map
                .get("input_audio")
                .and_then(Value::as_object)
                .and_then(|audio| audio.get("data"))
                .and_then(Value::as_str)
                .is_some_and(|data| !data.is_empty());
            !ok || rest_refused("")
        }
        _ => true,
    }
}

/// Spec 6.4 request check. Every part of `messages[].content[]` must pass
/// the allowlist in `part_refused`. String content is plain text.
pub fn has_remote_media(body: &Value) -> bool {
    let Some(messages) = body.get("messages").and_then(Value::as_array) else {
        return false;
    };
    messages.iter().any(|message| match message.get("content") {
        Some(Value::Array(parts)) => parts.iter().any(part_refused),
        Some(part @ Value::Object(_)) => part_refused(part),
        _ => false,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RouteTarget {
    Frontier,
    Local,
}

struct CheckedRequest {
    json: Value,
    body: Bytes,
    route: RouteTarget,
    transport: Arc<dyn InferenceTransport>,
    permit: Option<SlotPermit>,
}

/// The spec 6.4 request check, dual-transport routing, and spend/quota guard,
/// shared by the HTTP route and the in-process entry (`ModelProxy::chat_in_process`),
/// so a request from the core passes exactly the checks a request from the agent does.
async fn precheck(
    shared: &Shared,
    body: Bytes,
    policy: SessionPolicy,
) -> Result<CheckedRequest, (StatusCode, &'static str, &'static str)> {
    let parsed = if ti_break!("model-proxy-raw-json-forward") {
        serde_json::from_slice::<Value>(&body)
    } else {
        parse_json_unique(&body)
    };
    let Ok(mut json) = parsed else {
        return Err((StatusCode::BAD_REQUEST, "invalid_json", "body is not JSON"));
    };
    if !ti_break!("model-proxy-skip-media") && has_remote_media(&json) {
        return Err((
            StatusCode::BAD_REQUEST,
            "remote_media_refused",
            "only data: URLs are allowed in message content",
        ));
    }
    let model = json.get("model").and_then(Value::as_str);
    let local_transport = shared
        .local_transport
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    let (is_local_model, default_local_model) = {
        let local_models = shared
            .local_models
            .read()
            .unwrap_or_else(|p| p.into_inner());
        (
            model.is_some_and(|m| local_models.contains(m)),
            local_models.iter().next().cloned(),
        )
    };
    if is_local_model {
        let Some(local_transport) = local_transport else {
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "local_transport_unavailable",
                "local loopback transport is not configured",
            ));
        };
        let permit = match &shared.quota_governor {
            Some(gov) => Some(gov.acquire_local().await),
            None => None,
        };
        return Ok(CheckedRequest {
            json,
            body,
            route: RouteTarget::Local,
            transport: local_transport,
            permit,
        });
    }
    let is_frontier_model = {
        let models = shared.models.read().unwrap_or_else(|p| p.into_inner());
        model.is_some_and(|m| models.contains(m))
    };
    if !is_frontier_model {
        return Err((
            StatusCode::BAD_REQUEST,
            "model_not_allowed",
            "model is not the selected model",
        ));
    }
    if policy.is_autonomous
        && let Some(gov) = &shared.quota_governor
    {
        let local_overflow_ready = local_transport.is_some() && default_local_model.is_some();
        match gov
            .acquire(QuotaRequest {
                is_autonomous: true,
                allow_pay_per_token: policy.allow_pay_per_token,
                local_eligible: policy.local_eligible,
                has_local_transport: local_overflow_ready,
            })
            .await
        {
            Ok(SlotGrant::Frontier(permit)) => {
                return Ok(CheckedRequest {
                    json,
                    body,
                    route: RouteTarget::Frontier,
                    transport: shared.transport.clone(),
                    permit: Some(permit),
                });
            }
            Ok(SlotGrant::Local(permit)) => {
                let Some(local_transport) = local_transport else {
                    return Err((
                        StatusCode::SERVICE_UNAVAILABLE,
                        "local_transport_unavailable",
                        "local loopback transport is not configured",
                    ));
                };
                let Some(local_model) = default_local_model else {
                    return Err((
                        StatusCode::SERVICE_UNAVAILABLE,
                        "local_model_unavailable",
                        "no local model is configured for overflow",
                    ));
                };
                if let Some(obj) = json.as_object_mut() {
                    obj.insert("model".to_string(), Value::String(local_model));
                }
                let rewritten = serde_json::to_vec(&json).map_err(|_| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "local_rewrite_failed",
                        "could not rewrite model for local overflow",
                    )
                })?;
                return Ok(CheckedRequest {
                    json,
                    body: Bytes::from(rewritten),
                    route: RouteTarget::Local,
                    transport: local_transport,
                    permit: Some(permit),
                });
            }
            Err(QuotaError::BillingModeRefused(_)) => {
                return Err((
                    StatusCode::FORBIDDEN,
                    "billing_mode_refused",
                    "autonomous request refused by billing mode",
                ));
            }
        }
    }
    if !shared.spend.admit(shared.events.as_ref()).await {
        return Err((
            StatusCode::TOO_MANY_REQUESTS,
            "spend_stopped",
            "stopped by the user",
        ));
    }
    Ok(CheckedRequest {
        json,
        body,
        route: RouteTarget::Frontier,
        transport: shared.transport.clone(),
        permit: None,
    })
}

/// Why an in-process request did not return a body.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InProcessError {
    #[error("{code}: {message}")]
    Refused {
        status: u16,
        code: &'static str,
        message: &'static str,
    },
    #[error("upstream answered {status}")]
    Upstream { status: u16 },
    #[error("could not reach Texas Inference")]
    Unreachable,
    #[error("answer larger than the limit")]
    TooLarge,
}

/// In-process requests to the model proxy (see `ModelProxy::in_process`).
#[derive(Clone)]
pub struct InProcess(Arc<Shared>);

impl InProcess {
    /// A request from the core itself (the report narrative, spec 10.7),
    /// through the same request check, model check, spend guard, request
    /// log, error scrubbing, and error events as a request from the agent.
    /// Non-streaming only. The answer is collected up to `limit` bytes.
    pub async fn chat(&self, body: Bytes, limit: usize) -> Result<Bytes, InProcessError> {
        let shared = &*self.0;
        let started = Instant::now();
        let request_bytes = body.len();
        if request_bytes > MAX_BODY {
            log_request("POST", IN_PROCESS_PATH, 413, started, request_bytes, 0);
            return Err(InProcessError::TooLarge);
        }
        let checked = match precheck(shared, body, SessionPolicy::default()).await {
            Ok(checked) => checked,
            Err((status, code, message)) => {
                log_request(
                    "POST",
                    IN_PROCESS_PATH,
                    status.as_u16(),
                    started,
                    request_bytes,
                    0,
                );
                return Err(InProcessError::Refused {
                    status: status.as_u16(),
                    code,
                    message,
                });
            }
        };
        if checked.json.get("stream").and_then(Value::as_bool) == Some(true) {
            log_request("POST", IN_PROCESS_PATH, 400, started, request_bytes, 0);
            return Err(InProcessError::Refused {
                status: 400,
                code: "stream_refused",
                message: "in-process requests do not stream",
            });
        }
        let upstream = match checked.transport.chat(checked.body, false).await {
            Ok(upstream) => {
                if checked.route == RouteTarget::Frontier
                    && let Some(gov) = &shared.quota_governor
                {
                    gov.record_frontier_response(upstream.status, &upstream.rate_limit);
                }
                upstream
            }
            Err(TransportError::Upstream { status, body }) => {
                let body = shared.scrubber_now().scrub(&body, ERROR_BODY_LIMIT);
                error_events(shared, status, &body);
                log_request(
                    "POST",
                    IN_PROCESS_PATH,
                    status,
                    started,
                    request_bytes,
                    body.len() as u64,
                );
                return Err(InProcessError::Upstream { status });
            }
            Err(other) => {
                tracing::warn!(error = %other, "model proxy in-process upstream failure");
                log_request("POST", IN_PROCESS_PATH, 502, started, request_bytes, 0);
                return Err(InProcessError::Unreachable);
            }
        };
        let status = upstream.status;
        let mut stream = upstream.body;
        let mut collected = Vec::new();
        while let Some(chunk) = stream.next().await {
            let Ok(chunk) = chunk else {
                log_request(
                    "POST",
                    IN_PROCESS_PATH,
                    502,
                    started,
                    request_bytes,
                    collected.len() as u64,
                );
                return Err(InProcessError::Unreachable);
            };
            collected.extend_from_slice(&chunk);
            if collected.len() > limit.max(ERROR_BODY_LIMIT) {
                log_request(
                    "POST",
                    IN_PROCESS_PATH,
                    status,
                    started,
                    request_bytes,
                    collected.len() as u64,
                );
                return Err(InProcessError::TooLarge);
            }
        }
        if !(200..300).contains(&status) {
            let body = shared.scrubber_now().scrub(&collected, ERROR_BODY_LIMIT);
            error_events(shared, status, &body);
            log_request(
                "POST",
                IN_PROCESS_PATH,
                status,
                started,
                request_bytes,
                body.len() as u64,
            );
            return Err(InProcessError::Upstream { status });
        }
        log_request(
            "POST",
            IN_PROCESS_PATH,
            status,
            started,
            request_bytes,
            collected.len() as u64,
        );
        Ok(Bytes::from(collected))
    }
}

/// The path the request log shows for the core's own requests.
pub const IN_PROCESS_PATH: &str = "in-process:/v1/chat/completions";

async fn chat(State(shared): State<Arc<Shared>>, request: Request) -> Response {
    let started = Instant::now();
    let path = request.uri().path().to_string();
    let policy = request
        .extensions()
        .get::<SessionPolicy>()
        .copied()
        .unwrap_or_default();
    #[cfg(feature = "breaks")]
    let client_auth = request.headers().get(header::AUTHORIZATION).cloned();
    let body = match axum::body::to_bytes(request.into_body(), MAX_BODY).await {
        Ok(body) => body,
        Err(_) => {
            log_request("POST", &path, 413, started, 0, 0);
            return error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "request_too_large",
                "body over 32 MB",
            );
        }
    };
    let request_bytes = body.len();
    let refuse = |status: StatusCode, code: &str, message: &str| {
        log_request("POST", &path, status.as_u16(), started, request_bytes, 0);
        error_response(status, code, message)
    };
    let checked = match precheck(&shared, body, policy).await {
        Ok(checked) => checked,
        Err((status, code, message)) => return refuse(status, code, message),
    };
    let stream = checked
        .json
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let call = checked.transport.chat(checked.body, stream);
    #[cfg(feature = "breaks")]
    let call = {
        let forwarded = ti_break!("model-proxy-forward-auth")
            .then_some(client_auth)
            .flatten()
            .map(|v| reqwest::header::HeaderValue::from_bytes(v.as_bytes()).expect("valid header"));
        Box::pin(crate::breaks::FORWARDED_AUTH.scope(forwarded, call))
    };
    match call.await {
        Ok(upstream) => {
            if checked.route == RouteTarget::Frontier
                && let Some(gov) = &shared.quota_governor
            {
                gov.record_frontier_response(upstream.status, &upstream.rate_limit);
            }
            upstream_response(
                &shared,
                upstream,
                "POST",
                path,
                started,
                request_bytes,
                checked.permit,
            )
            .await
        }
        Err(err) => transport_error(&shared, err, "POST", &path, started, request_bytes),
    }
}

async fn models(State(shared): State<Arc<Shared>>, request: Request) -> Response {
    let started = Instant::now();
    let path = request.uri().path().to_string();
    match shared.transport.models().await {
        Ok(body) => {
            log_request("GET", &path, 200, started, 0, body.len() as u64);
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .expect("static response parts")
        }
        Err(err) => transport_error(&shared, err, "GET", &path, started, 0),
    }
}

fn transport_error(
    shared: &Shared,
    err: TransportError,
    method: &str,
    path: &str,
    started: Instant,
    request_bytes: usize,
) -> Response {
    match err {
        TransportError::Upstream { status, body } => {
            let body = shared.scrubber_now().scrub(&body, ERROR_BODY_LIMIT);
            error_events(shared, status, &body);
            log_request(
                method,
                path,
                status,
                started,
                request_bytes,
                body.len() as u64,
            );
            Response::builder()
                .status(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .expect("static response parts")
        }
        TransportError::BodyTooLarge { .. } => {
            log_request(method, path, 413, started, request_bytes, 0);
            error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "request_too_large",
                "body over 32 MB",
            )
        }
        other => {
            tracing::warn!(error = %other, "model proxy upstream failure");
            log_request(method, path, 502, started, request_bytes, 0);
            error_response(
                StatusCode::BAD_GATEWAY,
                "upstream_unreachable",
                "could not reach Texas Inference",
            )
        }
    }
}

fn parse_json_unique(raw: &[u8]) -> Result<Value, serde_json::Error> {
    struct UniqueValue(Value);

    impl<'de> serde::Deserialize<'de> for UniqueValue {
        fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct UniqueVisitor;
            impl<'de> serde::de::Visitor<'de> for UniqueVisitor {
                type Value = UniqueValue;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("any valid JSON value without duplicate object keys")
                }
                fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
                    Ok(UniqueValue(Value::Bool(v)))
                }
                fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
                    Ok(UniqueValue(Value::Number(v.into())))
                }
                fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
                    Ok(UniqueValue(Value::Number(v.into())))
                }
                fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
                    Ok(UniqueValue(
                        serde_json::Number::from_f64(v)
                            .map(Value::Number)
                            .unwrap_or(Value::Null),
                    ))
                }
                fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
                    Ok(UniqueValue(Value::String(v.to_owned())))
                }
                fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
                    Ok(UniqueValue(Value::String(v)))
                }
                fn visit_none<E>(self) -> Result<Self::Value, E> {
                    Ok(UniqueValue(Value::Null))
                }
                fn visit_unit<E>(self) -> Result<Self::Value, E> {
                    Ok(UniqueValue(Value::Null))
                }
                fn visit_seq<A: serde::de::SeqAccess<'de>>(
                    self,
                    mut seq: A,
                ) -> Result<Self::Value, A::Error> {
                    let mut out = Vec::new();
                    while let Some(elem) = seq.next_element::<UniqueValue>()? {
                        out.push(elem.0);
                    }
                    Ok(UniqueValue(Value::Array(out)))
                }
                fn visit_map<A: serde::de::MapAccess<'de>>(
                    self,
                    mut map: A,
                ) -> Result<Self::Value, A::Error> {
                    let mut out = serde_json::Map::new();
                    while let Some((k, v)) = map.next_entry::<String, UniqueValue>()? {
                        if out.contains_key(&k) {
                            return Err(serde::de::Error::custom("duplicate JSON key"));
                        }
                        out.insert(k, v.0);
                    }
                    Ok(UniqueValue(Value::Object(out)))
                }
            }
            deserializer.deserialize_any(UniqueVisitor)
        }
    }

    serde_json::from_slice::<UniqueValue>(raw).map(|u| u.0)
}

fn error_events(shared: &Shared, status: u16, body: &[u8]) {
    let text = String::from_utf8_lossy(body).to_lowercase();
    let event = match status {
        401 => Some((
            "api_key_rejected",
            "Texas Inference rejected the API key. Enter it again in Settings.",
        )),
        429 => Some((
            "rate_limited",
            "Texas Inference is limiting requests right now.",
        )),
        400 if text.contains("context length")
            || text.contains("context_length")
            || text.contains("context window") =>
        {
            Some((
                "context_exceeded",
                "This chat is longer than the model's context. Start a new chat with a summary.",
            ))
        }
        _ => None,
    };
    if let Some((code, message)) = event {
        shared.events.emit(CoreEvent::error(code, message));
    }
}

async fn upstream_response(
    shared: &Shared,
    upstream: UpstreamResponse,
    method: &str,
    path: String,
    started: Instant,
    request_bytes: usize,
    permit: Option<SlotPermit>,
) -> Response {
    let status = StatusCode::from_u16(upstream.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let content_type = upstream
        .content_type
        .as_deref()
        .and_then(|v| HeaderValue::from_str(v).ok());
    let mut builder = Response::builder().status(status);
    if let Some(ct) = content_type {
        builder = builder.header(header::CONTENT_TYPE, ct);
    }
    if status.is_success() {
        let body = LoggedStream {
            inner: upstream.body,
            bytes: 0,
            method: method.to_string(),
            path,
            status: status.as_u16(),
            started,
            request_bytes,
            _permit: permit,
        };
        return builder
            .body(Body::from_stream(body))
            .expect("static response parts");
    }
    // Non-2xx: buffer up to the limit (plus room to find a key across the
    // cut), scrub, pass on.
    let scrubber = shared.scrubber_now();
    let room = ERROR_BODY_LIMIT + scrubber.longest();
    let mut buffered = Vec::new();
    let mut stream = upstream.body;
    while buffered.len() < room {
        match stream.next().await {
            Some(Ok(chunk)) => buffered.extend_from_slice(&chunk),
            _ => break,
        }
    }
    buffered.truncate(room);
    let body = scrubber.scrub(&buffered, ERROR_BODY_LIMIT);
    error_events(shared, status.as_u16(), &body);
    log_request(
        method,
        &path,
        status.as_u16(),
        started,
        request_bytes,
        body.len() as u64,
    );
    builder
        .body(Body::from(body))
        .expect("static response parts")
}

/// Streams the upstream body through unchanged and logs sizes at the end.
struct LoggedStream {
    inner: crate::transport::ByteStream,
    bytes: u64,
    method: String,
    path: String,
    status: u16,
    started: Instant,
    request_bytes: usize,
    _permit: Option<SlotPermit>,
}

impl Stream for LoggedStream {
    type Item = Result<Bytes, io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                self.bytes += chunk.len() as u64;
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(Some(Err(err))) => {
                Poll::Ready(Some(Err(io::Error::other(err.to_string()))))
            }
            other => other.map(|_| None),
        }
    }
}

impl Drop for LoggedStream {
    fn drop(&mut self) {
        log_request(
            &self.method,
            &self.path,
            self.status,
            self.started,
            self.request_bytes,
            self.bytes,
        );
    }
}

#[cfg(test)]
mod tests;
