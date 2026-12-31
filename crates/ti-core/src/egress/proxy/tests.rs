//! UT-07 egress proxy tests. Nothing leaves loopback: DNS is a fake table and
//! the connector records the resolved address, then connects to a local echo
//! server in its place.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::*;
use crate::egress::credential::{CredentialScope, MintedCredential};
use crate::egress::log::EgressSource;
use crate::testutil::{CaptureSink, NOT_A_PID};

struct FakeDns(HashMap<String, Vec<IpAddr>>);

impl Resolver for FakeDns {
    fn resolve(&self, host: String, port: u16) -> BoxFuture<'static, io::Result<Vec<SocketAddr>>> {
        let answer = self.0.get(&host).cloned();
        Box::pin(async move {
            answer
                .map(|ips| {
                    ips.into_iter()
                        .map(|ip| SocketAddr::new(ip, port))
                        .collect()
                })
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such host"))
        })
    }
}

/// Records each address it is asked for and connects to the echo server.
struct RecordingConnector {
    echo: SocketAddr,
    seen: Arc<Mutex<Vec<SocketAddr>>>,
}

impl Connector for RecordingConnector {
    fn connect(&self, addr: SocketAddr) -> BoxFuture<'static, io::Result<TcpStream>> {
        self.seen.lock().unwrap().push(addr);
        let echo = self.echo;
        Box::pin(async move { TcpStream::connect(echo).await })
    }
}

#[derive(Clone)]
enum Script {
    Answer(EgressChoice),
    Never,
    OnNotify(Arc<tokio::sync::Notify>, EgressChoice),
}

struct ScriptedPrompter {
    script: Mutex<Script>,
    asks: Arc<Mutex<Vec<EgressAsk>>>,
}

impl EgressPrompter for ScriptedPrompter {
    fn ask(&self, ask: EgressAsk) -> BoxFuture<'static, EgressChoice> {
        self.asks.lock().unwrap().push(ask);
        let script = self.script.lock().unwrap().clone();
        Box::pin(async move {
            match script {
                Script::Answer(choice) => choice,
                Script::Never => std::future::pending().await,
                Script::OnNotify(notify, choice) => {
                    notify.notified().await;
                    choice
                }
            }
        })
    }
}

struct FailingLookup;
impl PeerLookup for FailingLookup {
    fn held_by(&self, _: u32, _: SocketAddr, _: SocketAddr) -> io::Result<bool> {
        Err(io::Error::other("lookup failed"))
    }
}

const PUBLIC: &str = "93.184.215.14";

struct Rig {
    proxy: EgressProxy,
    creds: EgressCredentials,
    grants: EgressGrants,
    agent: AgentPid,
    asks: Arc<Mutex<Vec<EgressAsk>>>,
    connects: Arc<Mutex<Vec<SocketAddr>>>,
    prompter: Arc<ScriptedPrompter>,
    log: EgressLog,
    _dir: tempfile::TempDir,
}

async fn echo_server() -> SocketAddr {
    let listener = crate::net::bind_loopback(crate::net::LOOPBACK).unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let (mut r, mut w) = s.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
            });
        }
    });
    addr
}

async fn rig_with(script: Script, lookup: Arc<dyn PeerLookup>, timeout: Duration) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let log = EgressLog::new(dir.path().join("egress-log.jsonl"));
    let mut dns = HashMap::new();
    let public: IpAddr = PUBLIC.parse().unwrap();
    for host in [
        "example.com",
        "github.com",
        "api.github.com",
        "codeload.github.com",
    ] {
        dns.insert(host.to_string(), vec![public]);
    }
    dns.insert("internal.example".into(), vec!["10.1.2.3".parse().unwrap()]);
    dns.insert(
        "mixed.example".into(),
        vec![public, "127.0.0.1".parse().unwrap()],
    );
    dns.insert(
        "mapped.example".into(),
        vec!["::ffff:127.0.0.1".parse().unwrap()],
    );
    dns.insert(
        "nat64.example".into(),
        vec!["64:ff9b::a00:1".parse().unwrap()],
    );
    dns.insert("cgnat.example".into(), vec!["100.64.1.1".parse().unwrap()]);
    dns.insert("zero.example".into(), vec!["0.0.0.0".parse().unwrap()]);
    dns.insert(
        "linklocal.example".into(),
        vec!["169.254.169.254".parse().unwrap()],
    );
    dns.insert("ula.example".into(), vec!["fd00::1".parse().unwrap()]);
    dns.insert("xn--gthub-n2e.com".into(), vec![public]);
    let connects = Arc::new(Mutex::new(Vec::new()));
    let asks = Arc::new(Mutex::new(Vec::new()));
    let prompter = Arc::new(ScriptedPrompter {
        script: Mutex::new(script),
        asks: asks.clone(),
    });
    let creds = EgressCredentials::default();
    let grants = EgressGrants::default();
    let agent = AgentPid::default();
    agent.set(NOT_A_PID);
    let options = EgressProxyOptions {
        agent: agent.clone(),
        peer_lookup: lookup,
        credentials: creds.clone(),
        grants: grants.clone(),
        prompter: prompter.clone(),
        resolver: Arc::new(FakeDns(dns)),
        connector: Arc::new(RecordingConnector {
            echo: echo_server().await,
            seen: connects.clone(),
        }),
        log: log.clone(),
        prompt_timeout: timeout,
    };
    Rig {
        proxy: EgressProxy::start(options).await.unwrap(),
        creds,
        grants,
        agent,
        asks,
        connects,
        prompter,
        log,
        _dir: dir,
    }
}

async fn rig(script: Script) -> Rig {
    rig_with(script, Arc::new(SystemPeerLookup), Duration::from_secs(5)).await
}

fn scope(project: &str, chat: &str) -> CredentialScope {
    CredentialScope {
        project_id: project.into(),
        chat_id: chat.into(),
        turn_id: "t1".into(),
        command: "git push origin main".into(),
        tool_call_id: None,
    }
}

fn basic(cred: &MintedCredential) -> String {
    let raw = format!("{}:{}", cred.id, cred.secret.expose());
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(raw)
    )
}

/// Sends a request head and returns the status line and the open stream.
async fn send(rig: &Rig, head: &str) -> (String, TcpStream) {
    let mut stream = TcpStream::connect(rig.proxy.addr()).await.unwrap();
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte).await {
            Ok(1) => buf.push(byte[0]),
            _ => break,
        }
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    (text.lines().next().unwrap_or("").to_string(), stream)
}

async fn connect(rig: &Rig, target: &str, auth: Option<&str>) -> (String, TcpStream) {
    let auth = auth
        .map(|a| format!("Proxy-Authorization: {a}\r\n"))
        .unwrap_or_default();
    send(
        rig,
        &format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n{auth}\r\n"),
    )
    .await
}

#[tokio::test]
async fn no_auth_is_407() {
    let rig = rig(Script::Answer(EgressChoice::Session)).await;
    let (status, _) = connect(&rig, "example.com:443", None).await;
    assert!(status.starts_with("HTTP/1.1 407"), "{status}");
    let (status, _) = connect(&rig, "example.com:443", Some("Basic !!!")).await;
    assert!(status.starts_with("HTTP/1.1 407"), "{status}");
    let (status, _) = connect(&rig, "example.com:443", Some("Bearer abc")).await;
    assert!(status.starts_with("HTTP/1.1 407"), "{status}");
    assert!(rig.asks.lock().unwrap().is_empty());
    assert!(rig.connects.lock().unwrap().is_empty());
    let log = rig.log.read_all();
    assert_eq!(log.len(), 3);
    assert!(
        log.iter()
            .all(|e| e.reason == "no_valid_credential" && e.source == EgressSource::Unknown)
    );
}

#[tokio::test]
async fn expired_credential_is_407() {
    let rig = rig(Script::Answer(EgressChoice::Session)).await;
    let exited = rig.creds.mint(scope("p1", "c1"));
    let turn = rig.creds.mint(scope("p1", "c1"));
    let stopped = rig.creds.mint(scope("p1", "c2"));
    let (status, _) = connect(&rig, "example.com:443", Some(&basic(&exited))).await;
    assert!(status.starts_with("HTTP/1.1 200"), "{status}");

    rig.creds.command_exited(&exited.id);
    rig.creds.end_turn("p1-unrelated", "t1");
    let (status, _) = connect(&rig, "example.com:443", Some(&basic(&exited))).await;
    assert!(status.starts_with("HTTP/1.1 407"), "command exit: {status}");
    rig.creds.end_turn("c1", "t1");
    let (status, _) = connect(&rig, "example.com:443", Some(&basic(&turn))).await;
    assert!(status.starts_with("HTTP/1.1 407"), "turn end: {status}");
    rig.creds.revoke_chat("c2");
    let (status, _) = connect(&rig, "example.com:443", Some(&basic(&stopped))).await;
    assert!(status.starts_with("HTTP/1.1 407"), "stop: {status}");
    // A wrong secret for a live id is the same as no credential.
    let live = rig.creds.mint(scope("p1", "c3"));
    let forged = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{}:guess", live.id))
    );
    let (status, _) = connect(&rig, "example.com:443", Some(&forged)).await;
    assert!(status.starts_with("HTTP/1.1 407"), "{status}");
}

#[tokio::test]
async fn non_443_port_is_403() {
    let rig = rig(Script::Answer(EgressChoice::Session)).await;
    let cred = rig.creds.mint(scope("p1", "c1"));
    for target in [
        "example.com:80",
        "example.com:22",
        "example.com:8443",
        "example.com:4430",
        "example.com",
    ] {
        let (status, _) = connect(&rig, target, Some(&basic(&cred))).await;
        assert!(status.starts_with("HTTP/1.1 403"), "{target}: {status}");
    }
    assert!(rig.connects.lock().unwrap().is_empty());
}

#[tokio::test]
async fn plain_http_is_403() {
    let rig = rig(Script::Answer(EgressChoice::Session)).await;
    let cred = rig.creds.mint(scope("p1", "c1"));
    let head = format!(
        "GET http://example.com/ HTTP/1.1\r\nHost: example.com\r\nProxy-Authorization: {}\r\n\r\n",
        basic(&cred)
    );
    let (status, _) = send(&rig, &head).await;
    assert!(status.starts_with("HTTP/1.1 403"), "{status}");
    assert!(rig.connects.lock().unwrap().is_empty());
}

#[tokio::test]
async fn refused_ranges_after_resolution() {
    let rig = rig(Script::Answer(EgressChoice::Session)).await;
    let cred = rig.creds.mint(scope("p1", "c1"));
    for host in [
        "internal.example",
        "mixed.example",
        "mapped.example",
        "nat64.example",
        "cgnat.example",
        "zero.example",
        "linklocal.example",
        "ula.example",
        "localhost",
    ] {
        let (status, _) = connect(&rig, &format!("{host}:443"), Some(&basic(&cred))).await;
        assert!(status.starts_with("HTTP/1.1 403"), "{host}: {status}");
    }
    assert!(
        rig.connects.lock().unwrap().is_empty(),
        "no refused address was dialed"
    );
    assert!(
        rig.asks.lock().unwrap().is_empty(),
        "refused hosts are never offered"
    );
}

#[tokio::test]
async fn refused_ip_literals() {
    let rig = rig(Script::Answer(EgressChoice::Session)).await;
    let cred = rig.creds.mint(scope("p1", "c1"));
    for target in [
        "127.0.0.1:443",
        "127.1:443",
        "2130706433:443",
        "0x7f.0.0.1:443",
        "0.0.0.0:443",
        "10.0.0.8:443",
        "[::1]:443",
        "[::ffff:127.0.0.1]:443",
        "[::ffff:7f00:1]:443",
        "[64:ff9b::7f00:1]:443",
        "[fe80::1]:443",
        "100.100.100.100:443",
    ] {
        let (status, _) = connect(&rig, target, Some(&basic(&cred))).await;
        assert!(status.starts_with("HTTP/1.1 403"), "{target}: {status}");
    }
    assert!(rig.connects.lock().unwrap().is_empty());
}

#[tokio::test]
async fn connect_goes_to_the_resolved_socket_addr() {
    let rig = rig(Script::Answer(EgressChoice::Session)).await;
    let cred = rig.creds.mint(scope("p1", "c1"));
    let (status, mut stream) = connect(&rig, "Example.COM.:443", Some(&basic(&cred))).await;
    assert!(status.starts_with("HTTP/1.1 200"), "{status}");
    stream.write_all(b"ping through the tunnel").await.unwrap();
    let mut buf = [0u8; 23];
    stream.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"ping through the tunnel");
    drop(stream);
    let expected: SocketAddr = format!("{PUBLIC}:443").parse().unwrap();
    assert_eq!(rig.connects.lock().unwrap().as_slice(), [expected]);
    let ask = rig.asks.lock().unwrap()[0].clone();
    assert_eq!(ask.host, "example.com");
    assert_eq!(ask.chat_id, "c1");
    assert_eq!(ask.command, "git push origin main");
}

#[tokio::test]
async fn idna_lookalike_is_shown_in_ascii() {
    let rig = rig(Script::Answer(EgressChoice::Deny)).await;
    let cred = rig.creds.mint(scope("p1", "c1"));
    let (status, _) = connect(&rig, "g\u{456}thub.com:443", Some(&basic(&cred))).await;
    assert!(status.starts_with("HTTP/1.1 403"), "{status}");
    let asks = rig.asks.lock().unwrap();
    assert_eq!(asks.len(), 1);
    assert_eq!(asks[0].host, "xn--gthub-n2e.com");
    assert_eq!(asks[0].host_unicode.as_deref(), Some("g\u{456}thub.com"));
    assert_eq!(
        asks[0].group, None,
        "a look-alike never joins the GitHub group"
    );
}

#[tokio::test]
async fn ungranted_host_waits_then_denies() {
    assert_eq!(PROMPT_TIMEOUT, Duration::from_secs(60));
    let rig = rig_with(
        Script::Never,
        Arc::new(SystemPeerLookup),
        Duration::from_millis(300),
    )
    .await;
    let cred = rig.creds.mint(scope("p1", "c1"));
    let started = std::time::Instant::now();
    let (status, _) = connect(&rig, "example.com:443", Some(&basic(&cred))).await;
    assert!(status.starts_with("HTTP/1.1 403"), "{status}");
    assert!(started.elapsed() >= Duration::from_millis(300));
    assert_eq!(rig.asks.lock().unwrap().len(), 1);
    assert!(rig.connects.lock().unwrap().is_empty());
    assert!(!rig.grants.is_granted("p1", "example.com"));
    let log = rig.log.read_all();
    assert_eq!(log.last().unwrap().reason, "prompt_timeout");
}

#[tokio::test]
async fn harness_self_is_denied_without_a_prompt() {
    let rig = rig(Script::Answer(EgressChoice::Session)).await;
    // This test process plays ti-agent.
    rig.agent.set(std::process::id());
    let cred = rig.creds.mint(scope("p1", "c1"));
    let (status, _) = connect(&rig, "example.com:443", Some(&basic(&cred))).await;
    assert!(status.starts_with("HTTP/1.1 403"), "{status}");
    let (status, _) = connect(&rig, "example.com:443", None).await;
    assert!(status.starts_with("HTTP/1.1 403"), "{status}");
    assert!(rig.asks.lock().unwrap().is_empty());
    assert!(rig.connects.lock().unwrap().is_empty());
    let log = rig.log.read_all();
    assert_eq!(log.len(), 2);
    assert!(
        log.iter()
            .all(|e| e.source == EgressSource::HarnessSelf && e.reason == "harness_self")
    );
    assert_eq!(log[0].host, "example.com");
}

#[tokio::test]
async fn failed_peer_lookup_denies() {
    let rig = rig_with(
        Script::Answer(EgressChoice::Session),
        Arc::new(FailingLookup),
        Duration::from_secs(5),
    )
    .await;
    let cred = rig.creds.mint(scope("p1", "c1"));
    let (status, _) = connect(&rig, "example.com:443", Some(&basic(&cred))).await;
    assert!(status.starts_with("HTTP/1.1 403"), "{status}");
    assert_eq!(rig.log.read_all()[0].reason, "peer_lookup_failed");
}

#[tokio::test]
async fn always_grant_in_project_a_does_not_apply_in_b() {
    let rig = rig(Script::Answer(EgressChoice::Always)).await;
    let a = rig.creds.mint(scope("A", "c1"));
    let (status, _) = connect(&rig, "example.com:443", Some(&basic(&a))).await;
    assert!(status.starts_with("HTTP/1.1 200"), "{status}");
    assert_eq!(rig.asks.lock().unwrap().len(), 1);
    // Same project: no second prompt.
    let (status, _) = connect(&rig, "example.com:443", Some(&basic(&a))).await;
    assert!(status.starts_with("HTTP/1.1 200"), "{status}");
    assert_eq!(rig.asks.lock().unwrap().len(), 1);
    // Project B asks again, and its denial holds.
    *rig.prompter.script.lock().unwrap() = Script::Answer(EgressChoice::Deny);
    let b = rig.creds.mint(scope("B", "c9"));
    let (status, _) = connect(&rig, "example.com:443", Some(&basic(&b))).await;
    assert!(status.starts_with("HTTP/1.1 403"), "{status}");
    assert_eq!(rig.asks.lock().unwrap().len(), 2);
    assert!(rig.grants.is_granted("A", "example.com"));
    assert!(!rig.grants.is_granted("B", "example.com"));
}

#[tokio::test]
async fn session_grant_skips_the_prompt() {
    let rig = rig(Script::Answer(EgressChoice::Session)).await;
    let cred = rig.creds.mint(scope("p1", "c1"));
    for _ in 0..3 {
        let (status, _) = connect(&rig, "example.com:443", Some(&basic(&cred))).await;
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
    }
    assert_eq!(rig.asks.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn host_group_is_granted_together() {
    let rig = rig(Script::Answer(EgressChoice::Session)).await;
    let cred = rig.creds.mint(scope("p1", "c1"));
    let (status, _) = connect(&rig, "github.com:443", Some(&basic(&cred))).await;
    assert!(status.starts_with("HTTP/1.1 200"), "{status}");
    assert_eq!(rig.asks.lock().unwrap()[0].group.as_deref(), Some("GitHub"));
    for host in ["api.github.com", "codeload.github.com"] {
        let (status, _) = connect(&rig, &format!("{host}:443"), Some(&basic(&cred))).await;
        assert!(status.starts_with("HTTP/1.1 200"), "{host}: {status}");
    }
    assert_eq!(rig.asks.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn revoke_closes_live_tunnels() {
    let rig = rig(Script::Answer(EgressChoice::Session)).await;
    let cred = rig.creds.mint(scope("p1", "c1"));
    let (status, mut stream) = connect(&rig, "example.com:443", Some(&basic(&cred))).await;
    assert!(status.starts_with("HTTP/1.1 200"), "{status}");
    stream.write_all(b"hi").await.unwrap();
    let mut buf = [0u8; 2];
    stream.read_exact(&mut buf).await.unwrap();
    rig.creds.revoke_chat("c1");
    let mut rest = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut rest)).await;
    assert!(read.is_ok(), "the tunnel stayed open after Stop");
    tokio::time::sleep(Duration::from_millis(50)).await;
    let last = rig.log.read_all().pop().unwrap();
    assert_eq!(last.reason, "credential_ended");
}

#[tokio::test]
async fn egress_log_holds_no_content() {
    let rig = rig(Script::Answer(EgressChoice::Session)).await;
    let cred = rig.creds.mint(scope("p1", "c1"));
    let (_, mut stream) = connect(&rig, "example.com:443", Some(&basic(&cred))).await;
    stream.write_all(b"SECRET-PAYLOAD-123").await.unwrap();
    let mut buf = [0u8; 18];
    stream.read_exact(&mut buf).await.unwrap();
    stream.shutdown().await.unwrap();
    let mut rest = Vec::new();
    let _ = stream.read_to_end(&mut rest).await;
    let mut entry = None;
    for _ in 0..50 {
        entry = rig
            .log
            .read_all()
            .into_iter()
            .find(|e| e.decision == "allowed");
        if entry.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let entry = entry.expect("allowed entry logged");
    assert_eq!(entry.bytes_up, 18);
    assert_eq!(entry.bytes_down, 18);
    assert_eq!(entry.port, 443);
    assert_eq!(
        entry.source,
        EgressSource::Command {
            project_id: "p1".into(),
            chat_id: "c1".into(),
            command: "git push origin main".into()
        }
    );
    let text = std::fs::read_to_string(rig.log.path()).unwrap();
    assert!(!text.contains("SECRET-PAYLOAD"));
    assert!(!text.contains(cred.secret.expose()));
}

#[tokio::test]
async fn listener_is_loopback() {
    let rig = rig(Script::Never).await;
    assert_eq!(rig.proxy.addr().ip(), crate::net::LOOPBACK);
}

#[tokio::test]
async fn ui_prompter_emits_egress_request_and_takes_the_answer() {
    let sink = CaptureSink::default();
    let prompter = UiEgressPrompter::new(Arc::new(sink.clone()));
    let ask = EgressAsk {
        request_id: "r1".into(),
        project_id: "p1".into(),
        chat_id: "c1".into(),
        command: "npm install".into(),
        host: "registry.npmjs.org".into(),
        host_unicode: None,
        port: 443,
        group: Some("npm".into()),
        tool_call_id: Some("call_shell_7".into()),
    };
    let waiting = prompter.ask(ask);
    assert_eq!(
        sink.events(),
        vec![CoreEvent::EgressRequest {
            tool_call_id: Some("call_shell_7".into()),
            request_id: "r1".into(),
            host: "registry.npmjs.org".into(),
            host_unicode: None,
            port: 443,
            chat_id: "c1".into(),
            command: "npm install".into(),
            group: Some("npm".into()),
        }]
    );
    assert!(!prompter.answer("other", EgressChoice::Always));
    assert!(prompter.answer("r1", EgressChoice::Always));
    assert_eq!(waiting.await, EgressChoice::Always);
    // A timed-out request is gone: a late answer is refused.
    let late = prompter.ask(EgressAsk {
        request_id: "r2".into(),
        ..EgressAskDefaults::ask()
    });
    drop(late);
    assert!(!prompter.answer("r2", EgressChoice::Session));
}

struct EgressAskDefaults;
impl EgressAskDefaults {
    fn ask() -> EgressAsk {
        EgressAsk {
            request_id: String::new(),
            project_id: "p".into(),
            chat_id: "c".into(),
            command: "x".into(),
            host: "example.com".into(),
            host_unicode: None,
            port: 443,
            group: None,
            tool_call_id: None,
        }
    }
}

#[test]
fn authority_and_basic_parsing() {
    assert_eq!(
        split_authority("example.com:443"),
        Some(("example.com", 443))
    );
    assert_eq!(split_authority("[::1]:443"), Some(("[::1]", 443)));
    assert_eq!(split_authority("example.com"), None);
    assert_eq!(split_authority("example.com:+443"), None);
    assert_eq!(split_authority("[::1]443"), None);
    let header = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode("id:se:cret")
    );
    assert_eq!(parse_basic(&header), Some(("id".into(), "se:cret".into())));
    assert_eq!(parse_basic("Digest abc"), None);
}

// ---- Audit regression tests (step 4 audit: m4 and probes) ----

/// m4: connections without a credential are logged within a cap.
#[tokio::test]
async fn unauthenticated_log_entries_are_capped() {
    use crate::egress::log::UNAUTH_LOG_LIMIT;
    let rig = rig(Script::Answer(EgressChoice::Session)).await;
    for _ in 0..(UNAUTH_LOG_LIMIT + 20) {
        let (status, _) = connect(&rig, "example.com:443", None).await;
        assert!(status.starts_with("HTTP/1.1 407"), "{status}");
    }
    assert_eq!(rig.log.read_all().len(), UNAUTH_LOG_LIMIT as usize);
    // A credentialed connection is still logged.
    let cred = rig.creds.mint(scope("p1", "c1"));
    let (status, _) = connect(&rig, "example.com:80", Some(&basic(&cred))).await;
    assert!(status.starts_with("HTTP/1.1 403"));
    assert_eq!(rig.log.read_all().last().unwrap().reason, "port_not_443");
}

#[tokio::test]
async fn audit_refused_literal_forms() {
    let rig = rig(Script::Answer(EgressChoice::Session)).await;
    let cred = rig.creds.mint(scope("p1", "c1"));
    for target in [
        "[::ffff:127.0.0.1]:443",
        "[::ffff:7f00:1]:443",
        "[fe80::1%25lo]:443",
        "[fe80::1%lo]:443",
        "0x7f.1:443",
        "0177.1:443",
        "2130706433:443",
        "127.0.0.1.:443",
        "LOCALHOST.:443",
        "user@example.com:443",
        "example.com@127.0.0.1:443",
        "\u{ff11}\u{ff12}\u{ff17}.0.0.1:443",
        "127\u{3002}0\u{3002}0\u{3002}1:443",
        "[::]:443",
        "[0:0:0:0:0:ffff:a00:1]:443",
        "[64:ff9b::7f00:1]:443",
        "[2002:7f00:1::]:443",
        "example.com:443 ",
        "example.com:+443",
    ] {
        let (status, _) = connect(&rig, target, Some(&basic(&cred))).await;
        assert!(!status.starts_with("HTTP/1.1 200"), "{target:?}: {status}");
    }
    assert!(
        rig.connects.lock().unwrap().is_empty(),
        "{:?}",
        rig.connects.lock().unwrap()
    );
    // A leading zero in the port is still port 443.
    let (status, _) = connect(&rig, "example.com:0443", Some(&basic(&cred))).await;
    assert!(status.starts_with("HTTP/1.1 200"), "{status}");
}

#[tokio::test]
async fn audit_pipelined_second_connect_and_header_tricks() {
    let rig = rig(Script::Answer(EgressChoice::Session)).await;
    let cred = rig.creds.mint(scope("p1", "c1"));
    // A pipelined second CONNECT is tunnel data for the first host only.
    let head = format!(
        "CONNECT example.com:443 HTTP/1.1\r\nProxy-Authorization: {}\r\n\r\nCONNECT internal.example:443 HTTP/1.1\r\n\r\n",
        basic(&cred)
    );
    let (status, mut stream) = send(&rig, &head).await;
    assert!(status.starts_with("HTTP/1.1 200"), "{status}");
    let mut buf = vec![0u8; 256];
    let n = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf))
        .await
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or(0);
    assert!(String::from_utf8_lossy(&buf[..n]).starts_with("CONNECT internal.example"));
    let expected: SocketAddr = format!("{PUBLIC}:443").parse().unwrap();
    assert_eq!(rig.connects.lock().unwrap().as_slice(), [expected]);
    for head in [
        format!(
            "CONNECT  example.com:443 HTTP/1.1\r\nProxy-Authorization: {}\r\n\r\n",
            basic(&cred)
        ),
        format!(
            "CONNECT example.com:443 HTTP/1.1\nProxy-Authorization: {}\r\n\r\n",
            basic(&cred)
        ),
        format!(
            "connect example.com:443 HTTP/1.1\r\nProxy-Authorization: {}\r\n\r\n",
            basic(&cred)
        ),
        format!(
            "CONNECT example.com:443 HTTP/1.1\r\nProxy-Authorization: {}\r\nProxy-Authorization: Basic Zm9vOmJhcg==\r\n\r\n",
            basic(&cred)
        ),
    ] {
        let (status, _) = send(&rig, &head).await;
        assert!(
            !status.starts_with("HTTP/1.1 200"),
            "{:?}: {status}",
            head.lines().next()
        );
    }
}

#[tokio::test]
async fn audit_credential_from_other_chat_project_scope() {
    let rig = rig(Script::Answer(EgressChoice::Deny)).await;
    rig.grants
        .record("p2", &["example.com"], EgressChoice::Always);
    let cred = rig.creds.mint(scope("p1", "c1"));
    let (status, _) = connect(&rig, "example.com:443", Some(&basic(&cred))).await;
    assert!(status.starts_with("HTTP/1.1 403"), "{status}");
}

#[tokio::test]
async fn ended_credential_does_not_persist_host_grant() {
    let release = Arc::new(tokio::sync::Notify::new());
    let rig = rig(Script::OnNotify(release.clone(), EgressChoice::Always)).await;
    let cred = rig.creds.mint(scope("p1", "c1"));
    let auth = basic(&cred);
    let addr = rig.proxy.addr();
    let req = tokio::spawn(async move {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let head =
            format!("CONNECT example.com:443 HTTP/1.1\r\nProxy-Authorization: {auth}\r\n\r\n");
        stream.write_all(head.as_bytes()).await.unwrap();
        let mut buf = [0u8; 256];
        let n = stream.read(&mut buf).await.unwrap();
        String::from_utf8_lossy(&buf[..n]).into_owned()
    });
    // Wait until the prompter has received the ask.
    for _ in 0..100 {
        if !rig.asks.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(rig.asks.lock().unwrap().len(), 1);
    // Revoke the credential BEFORE answering AllowAlways.
    rig.creds.revoke_chat("c1");
    release.notify_one();
    let status = req.await.unwrap();
    assert!(status.starts_with("HTTP/1.1 403"), "{status}");
    assert!(
        !rig.grants.is_granted("p1", "example.com"),
        "ended credential must not persist AllowAlways host grant"
    );
}
