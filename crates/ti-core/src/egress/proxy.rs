//! The egress proxy: HTTP CONNECT on `127.0.0.1:<random>` for approved shell
//! commands only (spec 6.5, BE-8). Order of checks for each connection:
//!
//! 1. Read the request head (8 KB, 10 s).
//! 2. Peer check: a connection held by the `ti-agent` process itself is
//!    denied at once, without a prompt, and logged as `harness_self`. A
//!    failed lookup denies.
//! 3. Only `CONNECT`: anything else gets 403.
//! 4. `Proxy-Authorization: Basic` with a live per-command credential, or 407.
//! 5. Port 443 only, or 403.
//! 6. Host: lowercase, trailing dot, IDNA to ASCII, IP literals parsed.
//! 7. Resolve once in the core. Any refused address in the answer denies.
//! 8. Consent per host and project: a grant, or an `egress_request` prompt
//!    that waits up to 60 s and then denies.
//! 9. Connect to the resolved `SocketAddr` (never the hostname again) and
//!    tunnel, counting bytes, until either side closes or the credential
//!    ends.
//!
//! Every connection is logged to `egress-log.jsonl` without content.

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;

use super::credential::{EgressCredentials, Verified};
use super::grants::{EgressChoice, EgressGrants, group_of};
use super::host::{NormalizedHost, is_refused, normalize};
use super::log::{EgressLog, EgressLogEntry, EgressSource};
use super::peer::{AgentPid, PeerLookup, SystemPeerLookup};
use crate::BoxFuture;
use crate::events::{CoreEvent, EventSink};

/// How long a prompt waits for the user before it denies.
pub const PROMPT_TIMEOUT: Duration = Duration::from_secs(60);
const HEAD_LIMIT: usize = 8 * 1024;
const HEAD_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// One consent question for the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressAsk {
    pub request_id: String,
    pub project_id: String,
    pub chat_id: String,
    pub command: String,
    /// ASCII form.
    pub host: String,
    pub host_unicode: Option<String>,
    pub port: u16,
    /// Name of the known host group, when the host is in one.
    pub group: Option<String>,
    /// The shell call whose credential asked.
    pub tool_call_id: Option<String>,
}

/// The consent callback.
pub trait EgressPrompter: Send + Sync + 'static {
    fn ask(&self, ask: EgressAsk) -> BoxFuture<'static, EgressChoice>;
}

type Pending = Arc<Mutex<HashMap<String, oneshot::Sender<EgressChoice>>>>;

/// Emits `egress_request` and waits for `answer_egress`.
#[derive(Clone)]
pub struct UiEgressPrompter {
    events: Arc<dyn EventSink>,
    pending: Pending,
}

impl UiEgressPrompter {
    pub fn new(events: Arc<dyn EventSink>) -> Self {
        Self {
            events,
            pending: Arc::default(),
        }
    }

    /// Delivers the user's answer. False when the request is unknown or
    /// already timed out.
    pub fn answer(&self, request_id: &str, choice: EgressChoice) -> bool {
        let sender = self
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(request_id);
        sender.is_some_and(|tx| tx.send(choice).is_ok())
    }
}

struct PendingGuard(Pending, String);

impl Drop for PendingGuard {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.1);
    }
}

impl EgressPrompter for UiEgressPrompter {
    fn ask(&self, ask: EgressAsk) -> BoxFuture<'static, EgressChoice> {
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(ask.request_id.clone(), tx);
        let guard = PendingGuard(self.pending.clone(), ask.request_id.clone());
        self.events.emit(CoreEvent::EgressRequest {
            tool_call_id: ask.tool_call_id,
            request_id: ask.request_id,
            host: ask.host,
            host_unicode: ask.host_unicode,
            port: ask.port,
            chat_id: ask.chat_id,
            command: ask.command,
            group: ask.group,
        });
        Box::pin(async move {
            let _guard = guard;
            rx.await.unwrap_or(EgressChoice::Deny)
        })
    }
}

/// DNS, resolved once in the core.
pub trait Resolver: Send + Sync + 'static {
    fn resolve(&self, host: String, port: u16) -> BoxFuture<'static, io::Result<Vec<SocketAddr>>>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemResolver;

impl Resolver for SystemResolver {
    fn resolve(&self, host: String, port: u16) -> BoxFuture<'static, io::Result<Vec<SocketAddr>>> {
        Box::pin(async move {
            Ok(tokio::net::lookup_host((host.as_str(), port))
                .await?
                .collect())
        })
    }
}

/// Opens the upstream connection. It takes a `SocketAddr`, never a name.
pub trait Connector: Send + Sync + 'static {
    fn connect(&self, addr: SocketAddr) -> BoxFuture<'static, io::Result<TcpStream>>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemConnector;

impl Connector for SystemConnector {
    fn connect(&self, addr: SocketAddr) -> BoxFuture<'static, io::Result<TcpStream>> {
        Box::pin(async move {
            tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "connect timed out"))?
        })
    }
}

pub struct EgressProxyOptions {
    pub agent: AgentPid,
    pub peer_lookup: Arc<dyn PeerLookup>,
    pub credentials: EgressCredentials,
    pub grants: EgressGrants,
    pub prompter: Arc<dyn EgressPrompter>,
    pub resolver: Arc<dyn Resolver>,
    pub connector: Arc<dyn Connector>,
    pub log: EgressLog,
    pub prompt_timeout: Duration,
}

impl EgressProxyOptions {
    /// Production defaults: OS peer lookup, DNS, and connect, 60 s prompts.
    pub fn new(
        agent: AgentPid,
        credentials: EgressCredentials,
        grants: EgressGrants,
        prompter: Arc<dyn EgressPrompter>,
        log: EgressLog,
    ) -> Self {
        Self {
            agent,
            peer_lookup: Arc::new(SystemPeerLookup),
            credentials,
            grants,
            prompter,
            resolver: Arc::new(SystemResolver),
            connector: Arc::new(SystemConnector),
            log,
            prompt_timeout: PROMPT_TIMEOUT,
        }
    }
}

pub struct EgressProxy {
    addr: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl EgressProxy {
    pub async fn start(options: EgressProxyOptions) -> io::Result<Self> {
        let listener = crate::net::bind_loopback(crate::net::LOOPBACK)?;
        let addr = listener.local_addr()?;
        let state = Arc::new(options);
        let task = tokio::spawn(async move {
            let mut failures = 0u32;
            loop {
                let (stream, client) = match listener.accept().await {
                    Ok(accepted) => {
                        failures = 0;
                        accepted
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "egress proxy accept failed");
                        tokio::time::sleep(crate::model_proxy::accept_backoff(failures)).await;
                        failures = failures.saturating_add(1);
                        continue;
                    }
                };
                let state = state.clone();
                tokio::spawn(async move {
                    handle(state, stream, client, addr).await;
                });
            }
        });
        Ok(Self { addr, task })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }
}

impl Drop for EgressProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Head {
    method: String,
    target: String,
    proxy_auth: Option<String>,
    leftover: Vec<u8>,
}

async fn read_head(stream: &mut TcpStream) -> Option<Head> {
    let mut buf = Vec::with_capacity(1024);
    let end = tokio::time::timeout(HEAD_TIMEOUT, async {
        let mut chunk = [0u8; 1024];
        loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                return Some(pos + 4);
            }
            if buf.len() >= HEAD_LIMIT {
                return None;
            }
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
    })
    .await
    .ok()??;
    let text = std::str::from_utf8(&buf[..end]).ok()?;
    let mut lines = text.split("\r\n");
    let mut parts = lines.next()?.split(' ');
    let (method, target, version) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || !matches!(version, "HTTP/1.1" | "HTTP/1.0") {
        return None;
    }
    let mut proxy_auth = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("proxy-authorization")
        {
            proxy_auth = Some(value.trim().to_string());
        }
    }
    Some(Head {
        method: method.to_string(),
        target: target.to_string(),
        proxy_auth,
        leftover: buf[end..].to_vec(),
    })
}

/// Splits a CONNECT authority into host text and port.
fn split_authority(target: &str) -> Option<(&str, u16)> {
    let (host, port) = if target.starts_with('[') {
        let close = target.find(']')?;
        let rest = target[close + 1..].strip_prefix(':')?;
        (&target[..=close], rest)
    } else {
        target.rsplit_once(':')?
    };
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((host, port.parse().ok()?))
}

fn parse_basic(value: &str) -> Option<(String, String)> {
    let (scheme, encoded) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .ok()?;
    let text = String::from_utf8(decoded).ok()?;
    let (id, secret) = text.split_once(':')?;
    Some((id.to_string(), secret.to_string()))
}

async fn respond(stream: &mut TcpStream, status: &str, extra: &str) {
    let text =
        format!("HTTP/1.1 {status}\r\n{extra}Content-Length: 0\r\nConnection: close\r\n\r\n");
    let _ = stream.write_all(text.as_bytes()).await;
    let _ = stream.shutdown().await;
}

const FORBIDDEN: &str = "403 Forbidden";

async fn handle(
    state: Arc<EgressProxyOptions>,
    mut stream: TcpStream,
    client: SocketAddr,
    server: SocketAddr,
) {
    let Some(head) = read_head(&mut stream).await else {
        respond(&mut stream, "400 Bad Request", "").await;
        return;
    };
    let is_connect = head.method == "CONNECT";
    let authority = if is_connect {
        split_authority(&head.target)
    } else {
        None
    };
    let (log_host, log_port) = authority
        .map(|(h, p)| (h.to_lowercase(), p))
        .unwrap_or_default();
    let log = |source: EgressSource, decision: &str, reason: &str| {
        let unauthenticated = source == EgressSource::Unknown;
        let entry = EgressLogEntry::new(&log_host, log_port, source, decision, reason);
        if unauthenticated {
            state.log.append_unauthenticated(&entry);
        } else {
            state.log.append(&entry);
        }
    };

    // 2. Peer check (BE-8).
    if let Some(pid) = state.agent.get() {
        let lookup = state.peer_lookup.clone();
        let held = tokio::task::spawn_blocking(move || lookup.held_by(pid, client, server))
            .await
            .unwrap_or_else(|e| Err(io::Error::other(e)));
        match held {
            Ok(true) if !ti_break!("egress-skip-harness-self") => {
                log(EgressSource::HarnessSelf, "denied", "harness_self");
                respond(&mut stream, FORBIDDEN, "").await;
                return;
            }
            Ok(_) => {}
            Err(_) => {
                log(EgressSource::Unknown, "denied", "peer_lookup_failed");
                respond(&mut stream, FORBIDDEN, "").await;
                return;
            }
        }
    }

    // 3. CONNECT only.
    if !is_connect {
        log(EgressSource::Unknown, "denied", "not_connect");
        respond(&mut stream, FORBIDDEN, "").await;
        return;
    }

    // 4. Per-command credential.
    let verified: Option<Verified> = head
        .proxy_auth
        .as_deref()
        .and_then(parse_basic)
        .and_then(|(id, secret)| state.credentials.verify(&id, &secret));
    let Some(verified) = verified else {
        log(EgressSource::Unknown, "denied", "no_valid_credential");
        respond(
            &mut stream,
            "407 Proxy Authentication Required",
            "Proxy-Authenticate: Basic realm=\"texas-inference\"\r\n",
        )
        .await;
        return;
    };
    let scope = verified.scope.clone();
    let source = EgressSource::Command {
        project_id: scope.project_id.clone(),
        chat_id: scope.chat_id.clone(),
        command: scope.command.clone(),
    };

    // 5. Port 443 only.
    let Some((raw_host, port)) = authority else {
        log(source, "denied", "bad_target");
        respond(&mut stream, FORBIDDEN, "").await;
        return;
    };
    if port != 443 {
        log(source, "denied", "port_not_443");
        respond(&mut stream, FORBIDDEN, "").await;
        return;
    }

    // 6. Host.
    let Ok(host) = normalize(raw_host) else {
        log(source, "denied", "invalid_host");
        respond(&mut stream, FORBIDDEN, "").await;
        return;
    };
    let log_entry = |decision: &str, reason: &str| {
        EgressLogEntry::new(&host.ascii, port, source.clone(), decision, reason)
    };

    // 7. Resolve once and refuse internal ranges.
    let addrs = match resolve(&state, &host, port).await {
        Ok(addrs) => addrs,
        Err(reason) => {
            state.log.append(&log_entry("denied", reason));
            respond(&mut stream, FORBIDDEN, "").await;
            return;
        }
    };

    // 8. Consent.
    if !state.grants.is_granted(&scope.project_id, &host.ascii) {
        let group = group_of(&host.ascii);
        let ask = EgressAsk {
            request_id: crate::secret::random_token(12).expose().to_string(),
            project_id: scope.project_id.clone(),
            chat_id: scope.chat_id.clone(),
            command: scope.command.clone(),
            host: host.ascii.clone(),
            host_unicode: host.unicode.clone(),
            port,
            group: group.map(|(name, _)| name.to_string()),
            tool_call_id: scope.tool_call_id.clone(),
        };
        let choice = tokio::time::timeout(state.prompt_timeout, state.prompter.ask(ask)).await;
        let (choice, reason) = match choice {
            Ok(choice) => (choice, "user_denied"),
            Err(_) => (EgressChoice::Deny, "prompt_timeout"),
        };
        if choice == EgressChoice::Deny {
            state.log.append(&log_entry("denied", reason));
            respond(&mut stream, FORBIDDEN, "").await;
            return;
        }
        if !ti_break!("egress-grant-after-cred-end") && *verified.ended.borrow() {
            state.log.append(&log_entry("denied", "credential_ended"));
            respond(&mut stream, FORBIDDEN, "").await;
            return;
        }
        let hosts: Vec<&str> = match group {
            Some((_, hosts)) => hosts.to_vec(),
            None => vec![host.ascii.as_str()],
        };
        state.grants.record(&scope.project_id, &hosts, choice);
    }
    if *verified.ended.borrow() {
        state.log.append(&log_entry("denied", "credential_ended"));
        respond(&mut stream, FORBIDDEN, "").await;
        return;
    }

    // 9. Connect to the resolved address and tunnel.
    let mut upstream = None;
    for addr in &addrs {
        if let Ok(conn) = state.connector.connect(*addr).await {
            upstream = Some(conn);
            break;
        }
    }
    let Some(mut upstream) = upstream else {
        state.log.append(&log_entry("denied", "connect_failed"));
        respond(&mut stream, "502 Bad Gateway", "").await;
        return;
    };
    if stream
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await
        .is_err()
    {
        return;
    }
    let up = AtomicU64::new(0);
    let down = AtomicU64::new(0);
    if !head.leftover.is_empty() {
        if upstream.write_all(&head.leftover).await.is_err() {
            return;
        }
        up.fetch_add(head.leftover.len() as u64, Ordering::Relaxed);
    }
    let (client_read, client_write) = stream.into_split();
    let (upstream_read, upstream_write) = upstream.into_split();
    let mut ended = verified.ended;
    let reason = tokio::select! {
        _ = async {
            tokio::join!(
                pump(client_read, upstream_write, &up),
                pump(upstream_read, client_write, &down)
            )
        } => "tunnel_closed",
        _ = async {
            loop {
                if *ended.borrow_and_update() {
                    break;
                }
                if ended.changed().await.is_err() {
                    break;
                }
            }
        } => "credential_ended",
    };
    let mut entry = log_entry("allowed", reason);
    entry.bytes_up = up.load(Ordering::Relaxed);
    entry.bytes_down = down.load(Ordering::Relaxed);
    state.log.append(&entry);
}

async fn resolve(
    state: &EgressProxyOptions,
    host: &NormalizedHost,
    port: u16,
) -> Result<Vec<SocketAddr>, &'static str> {
    let addrs = match host.ip {
        Some(ip) => vec![SocketAddr::new(ip, port)],
        None => state
            .resolver
            .resolve(host.ascii.clone(), port)
            .await
            .map_err(|_| "dns_failed")?,
    };
    if addrs.is_empty() {
        return Err("dns_failed");
    }
    if addrs.iter().any(|addr| is_refused(addr.ip())) {
        return Err("refused_address");
    }
    Ok(addrs)
}

async fn pump(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    count: &AtomicU64,
) {
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        match from.read(&mut buf).await {
            Ok(0) | Err(_) => {
                let _ = to.shutdown().await;
                return;
            }
            Ok(n) => {
                if to.write_all(&buf[..n]).await.is_err() {
                    return;
                }
                count.fetch_add(n as u64, Ordering::Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests;
