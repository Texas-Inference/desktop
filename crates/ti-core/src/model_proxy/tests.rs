//! UT-06 model proxy tests. The upstream is a mock on loopback. The test
//! process plays `ti-agent` (its pid is recorded), and a pid that cannot
//! exist plays a foreign process, so the real OS peer lookup runs on every
//! CI runner.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use serde_json::{Value, json};

use super::*;
use crate::testutil::{
    CaptureSink, Conn, LogCapture, MOCK_OK_BODY, MockUpstream, NOT_A_PID, Reply, canary_key,
};
use crate::transport::{
    PooledPlainKeyTransport, TransportKind, TransportStatus, VerificationSummary,
};

const MODEL: &str = "ti-test-model";

struct Rig {
    proxy: ModelProxy,
    upstream: MockUpstream,
    key: SecretString,
    token: SecretString,
    sink: CaptureSink,
    agent: AgentPid,
}

struct RigOptions {
    lookup: Option<Arc<dyn PeerLookup>>,
    transport: Option<Arc<dyn InferenceTransport>>,
    spend_limit: usize,
}

impl Default for RigOptions {
    fn default() -> Self {
        Self {
            lookup: None,
            transport: None,
            spend_limit: SPEND_LIMIT,
        }
    }
}

async fn rig_with(options: RigOptions) -> Rig {
    let upstream = MockUpstream::start().await;
    let key = canary_key();
    let transport: Arc<dyn InferenceTransport> = match options.transport {
        Some(t) => t,
        None => {
            Arc::new(PooledPlainKeyTransport::with_test_upstream(&key, &upstream.base()).unwrap())
        }
    };
    let sink = CaptureSink::default();
    let agent = AgentPid::default();
    agent.set(std::process::id());
    let mut opts = ModelProxyOptions::new(transport, agent.clone(), Arc::new(sink.clone()), &key);
    if let Some(lookup) = options.lookup {
        opts.peer_lookup = lookup;
    }
    opts.spend_limit = options.spend_limit;
    let proxy = ModelProxy::start(opts).await.unwrap();
    let token = proxy.rotate_token();
    proxy.set_allowed_models([MODEL.to_string()]);
    Rig {
        proxy,
        upstream,
        key,
        token,
        sink,
        agent,
    }
}

async fn rig() -> Rig {
    rig_with(RigOptions::default()).await
}

fn bearer(token: &SecretString) -> String {
    format!("Bearer {}", token.expose())
}

fn chat_body(content: Value) -> String {
    json!({"model": MODEL, "messages": [{"role": "user", "content": content}]}).to_string()
}

impl Rig {
    async fn conn(&self) -> Conn {
        Conn::open(self.proxy.addr()).await.unwrap()
    }

    async fn chat(&self, body: &str) -> Reply {
        let auth = bearer(&self.token);
        self.conn()
            .await
            .send(
                "POST",
                "/v1/chat/completions",
                &[
                    ("authorization", &auth),
                    ("content-type", "application/json"),
                ],
                body.to_string(),
            )
            .await
            .unwrap()
    }
}

fn code(reply: &Reply) -> String {
    reply.json()["error"]["code"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

#[tokio::test]
async fn no_token_is_401() {
    let rig = rig().await;
    let reply = rig
        .conn()
        .await
        .send("POST", "/v1/chat/completions", &[], chat_body(json!("hi")))
        .await
        .unwrap();
    assert_eq!(reply.status, 401);
    let reply = rig
        .conn()
        .await
        .send("GET", "/v1/models", &[], "")
        .await
        .unwrap();
    assert_eq!(reply.status, 401);
    assert_eq!(rig.upstream.count(), 0);
}

#[tokio::test]
async fn wrong_token_is_401() {
    let rig = rig().await;
    let wrong = random_token(32);
    for auth in [
        bearer(&wrong),
        format!("Bearer {}x", rig.token.expose()),
        format!("bearer {}", rig.token.expose()),
        rig.token.expose().to_string(),
        bearer(&rig.key),
    ] {
        let reply = rig
            .conn()
            .await
            .send(
                "POST",
                "/v1/chat/completions",
                &[("authorization", &auth)],
                chat_body(json!("hi")),
            )
            .await
            .unwrap();
        assert_eq!(reply.status, 401, "{auth}");
    }
    assert_eq!(rig.upstream.count(), 0);
}

#[tokio::test]
async fn right_token_from_recorded_peer_is_forwarded_with_the_api_key() {
    let rig = rig().await;
    let body = chat_body(json!("hello"));
    let reply = rig.chat(&body).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.text(), MOCK_OK_BODY);
    let seen = rig.upstream.last();
    assert_eq!(seen.path, "/v1/chat/completions");
    assert_eq!(
        seen.header("authorization").unwrap(),
        format!("Bearer {}", rig.key.expose())
    );
    assert_eq!(seen.body, body.as_bytes());
    assert!(rig.sink.events().is_empty());
}

#[tokio::test]
async fn right_token_from_another_process_is_403() {
    let rig = rig().await;
    rig.agent.set(NOT_A_PID);
    let reply = rig.chat(&chat_body(json!("hi"))).await;
    assert_eq!(reply.status, 403);
    assert_eq!(code(&reply), "model_proxy_foreign_peer");
    assert_eq!(rig.upstream.count(), 0);
    assert_eq!(rig.sink.error_codes(), ["model_proxy_foreign_peer"]);
    // No agent recorded at all: every peer is foreign.
    rig.agent.clear();
    assert_eq!(rig.chat(&chat_body(json!("hi"))).await.status, 403);
}

struct FailingLookup;
impl PeerLookup for FailingLookup {
    fn held_by(&self, _: u32, _: SocketAddr, _: SocketAddr) -> io::Result<bool> {
        Err(io::Error::other("lookup failed"))
    }
}

#[tokio::test]
async fn failed_peer_lookup_refuses_the_connection() {
    let rig = rig_with(RigOptions {
        lookup: Some(Arc::new(FailingLookup)),
        ..Default::default()
    })
    .await;
    let auth = bearer(&rig.token);
    let result = match Conn::open(rig.proxy.addr()).await {
        Ok(mut conn) => conn
            .send("GET", "/v1/models", &[("authorization", &auth)], "")
            .await
            .ok(),
        Err(_) => None,
    };
    assert!(
        result.is_none(),
        "connection must be refused, got {result:?}"
    );
    assert_eq!(rig.upstream.count(), 0);
}

#[tokio::test]
async fn client_authorization_never_forwarded() {
    let rig = rig().await;
    let auth = bearer(&rig.token);
    let reply = rig
        .conn()
        .await
        .send(
            "POST",
            "/v1/chat/completions",
            &[
                ("authorization", &auth),
                ("content-type", "application/json"),
                ("x-api-key", "client-header-canary"),
                ("cookie", "client-cookie-canary"),
                ("openai-organization", "client-org-canary"),
            ],
            chat_body(json!("hi")),
        )
        .await
        .unwrap();
    assert_eq!(reply.status, 200);
    let seen = rig.upstream.last();
    assert_eq!(
        seen.header("authorization").unwrap(),
        format!("Bearer {}", rig.key.expose())
    );
    for (name, value) in &seen.headers {
        assert!(
            !value.contains(rig.token.expose()),
            "token reached upstream in {name}"
        );
        assert!(
            !value.contains("canary") || name == "authorization",
            "client header {name} forwarded"
        );
    }
    // Upstream headers other than content-type do not reach the agent.
    assert!(reply.header("x-upstream-secret-header").is_none());
}

#[tokio::test]
async fn unknown_path_is_404() {
    let rig = rig().await;
    let auth = bearer(&rig.token);
    for (method, path) in [
        ("GET", "/v1/foo"),
        ("POST", "/v1/completions"),
        ("POST", "/v1/embeddings"),
        ("GET", "/v1/chat/completions"),
        ("POST", "/v1/models"),
        ("GET", "/"),
        ("POST", "/v1/chat/completions/../models"),
    ] {
        let reply = rig
            .conn()
            .await
            .send(method, path, &[("authorization", &auth)], "")
            .await
            .unwrap();
        assert_eq!(reply.status, 404, "{method} {path}");
    }
    assert_eq!(rig.upstream.count(), 0);
}

#[tokio::test]
async fn responses_api_is_404_with_its_code() {
    let rig = rig().await;
    let auth = bearer(&rig.token);
    let reply = rig
        .conn()
        .await
        .send("POST", "/v1/responses", &[("authorization", &auth)], "{}")
        .await
        .unwrap();
    assert_eq!(reply.status, 404);
    assert_eq!(code(&reply), "responses_api_unsupported");
    assert_eq!(rig.sink.error_codes(), ["responses_api_unsupported"]);
    assert_eq!(rig.upstream.count(), 0);
}

#[tokio::test]
async fn http_image_url_is_400() {
    let rig = rig().await;
    for content in [
        json!([{"type": "image_url", "image_url": {"url": "http://example.com/a.png"}}]),
        json!([{"type": "image_url", "image_url": {"url": "https://example.com/a.png"}}]),
        json!([{"type": "image_url", "image_url": {"url": "HTTP://example.com/a.png"}}]),
        json!([{"type": "image_url", "image_url": {"url": " data:image/png;base64,AAAA"}}]),
        json!([{"type": "image_url", "image_url": {"url": "file:///etc/passwd"}}]),
        json!([{"type": "image_url", "image_url": {"url": "//example.com/a.png"}}]),
        json!([{"type": "image_url", "image_url": "http://example.com/a.png"}]),
        json!([{"type": "image_url", "image_url": {"detail": "high"}}]),
        json!([{"type": "text", "text": "ok"}, {"type": "image_url", "image_url": {"url": "http://x/y"}}]),
        json!({"type": "image_url", "image_url": {"url": "http://example.com/a.png"}}),
    ] {
        let reply = rig.chat(&chat_body(content.clone())).await;
        assert_eq!(reply.status, 400, "{content}");
        assert_eq!(code(&reply), "remote_media_refused", "{content}");
    }
    assert_eq!(rig.upstream.count(), 0);
}

#[tokio::test]
async fn file_parts_and_remote_urls_are_400() {
    let rig = rig().await;
    for content in [
        json!([{"type": "file", "file": {"file_data": "data:application/pdf;base64,AAAA"}}]),
        json!([{"type": "input_file", "file_id": "f1"}]),
        json!([{"type": "input_audio", "input_audio": {"url": "https://example.com/a.wav"}}]),
        json!([{"type": "input_audio", "input_audio": {"data": "https://example.com/a.wav"}}]),
        json!([{"type": "video_url", "video_url": {"url": "data:video/mp4;base64,AAAA"}}]),
        json!([{"type": "text", "text": "hi", "url": "https://example.com/"}]),
        json!([{"type": "custom", "x": {"file_url": "https://example.com/f"}}]),
        json!([{"type": "custom", "x": [{"url": "ftp://example.com/f"}]}]),
        json!([{"type": "custom", "x": {"url": 7}}]),
    ] {
        let reply = rig.chat(&chat_body(content.clone())).await;
        assert_eq!(reply.status, 400, "{content}");
        assert_eq!(code(&reply), "remote_media_refused", "{content}");
    }
    assert_eq!(rig.upstream.count(), 0);
}

#[tokio::test]
async fn data_image_is_forwarded_unchanged() {
    let rig = rig().await;
    // Odd spacing proves the body is passed on byte for byte.
    let body = format!(
        "{{ \"model\" : \"{MODEL}\",\n \"messages\": [{{\"role\":\"user\",\"content\":[{{\"type\":\"text\",\"text\":\"see http://example.com in text\"}},{{\"type\":\"image_url\",\"image_url\":{{\"url\":\"data:image/png;base64,iVBORw0KGgo=\"}}}},{{\"type\":\"image_url\",\"image_url\":\"DATA:image/gif;base64,R0lG\"}}]}}]   }}"
    );
    let reply = rig.chat(&body).await;
    assert_eq!(reply.status, 200);
    assert_eq!(rig.upstream.last().body, body.as_bytes());
}

#[tokio::test]
async fn invalid_json_is_400() {
    let rig = rig().await;
    let reply = rig.chat("{not json").await;
    assert_eq!(reply.status, 400);
    assert_eq!(code(&reply), "invalid_json");
    assert_eq!(rig.upstream.count(), 0);
}

#[tokio::test]
async fn oversized_body_is_413() {
    let rig = rig().await;
    let body = " ".repeat(MAX_BODY + 1);
    let reply = rig.chat(&body).await;
    assert_eq!(reply.status, 413);
    assert_eq!(rig.upstream.count(), 0);
}

#[tokio::test]
async fn model_outside_allowed_set_is_400() {
    let rig = rig().await;
    for body in [
        json!({"model": "gpt-4o", "messages": []}).to_string(),
        json!({"messages": []}).to_string(),
        json!({"model": 5, "messages": []}).to_string(),
    ] {
        let reply = rig.chat(&body).await;
        assert_eq!(reply.status, 400, "{body}");
        assert_eq!(code(&reply), "model_not_allowed");
    }
    rig.proxy.set_allowed_models([]);
    assert_eq!(rig.chat(&chat_body(json!("hi"))).await.status, 400);
    assert_eq!(rig.upstream.count(), 0);
}

fn key_forms(key: &SecretString) -> Vec<String> {
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
    vec![
        key.expose().to_string(),
        STANDARD.encode(key.expose()),
        URL_SAFE_NO_PAD.encode(key.expose()),
    ]
}

#[tokio::test]
async fn upstream_error_body_has_the_key_scrubbed() {
    let rig = rig().await;
    let body = chat_body(json!("hi"));
    // The mock echoes the Authorization header it received in a 401 body.
    rig.upstream.respond_echo_auth(401);
    let reply = rig.chat(&body).await;
    assert_eq!(reply.status, 401);
    assert!(reply.text().contains("[redacted]"), "{}", reply.text());
    for form in key_forms(&rig.key) {
        assert!(
            !reply.text().contains(&form),
            "key form leaked: {}",
            reply.text()
        );
    }
    // Base64 forms.
    let forms = key_forms(&rig.key);
    rig.upstream.respond_with(
        500,
        "application/json",
        &format!("{{\"a\":\"{}\",\"b\":\"{}\"}}", forms[1], forms[2]),
    );
    let reply = rig.chat(&body).await;
    assert_eq!(reply.status, 500);
    for form in &forms {
        assert!(!reply.text().contains(form));
    }
    // Capped at 64 KB, and a key cut by the cap is still not shown.
    let pad = "x".repeat(ERROR_BODY_LIMIT - 12);
    rig.upstream.respond_with(
        500,
        "text/plain",
        &format!("{pad}{}{}", rig.key.expose(), "y".repeat(100_000)),
    );
    let reply = rig.chat(&body).await;
    assert!(reply.body.len() <= ERROR_BODY_LIMIT + "[redacted]".len());
    assert!(
        !reply.text().contains(&rig.key.expose()[..12]),
        "cut key prefix leaked"
    );
}

#[tokio::test]
async fn upstream_status_events() {
    let rig = rig().await;
    let body = chat_body(json!("hi"));
    rig.upstream
        .respond_with(401, "application/json", r#"{"error":"bad key"}"#);
    assert_eq!(rig.chat(&body).await.status, 401);
    rig.upstream
        .respond_with(429, "application/json", r#"{"error":"slow down"}"#);
    assert_eq!(rig.chat(&body).await.status, 429);
    rig.upstream.respond_with(
        400,
        "application/json",
        r#"{"error":{"message":"This model's maximum context length is 8192 tokens"}}"#,
    );
    let reply = rig.chat(&body).await;
    assert_eq!(reply.status, 400);
    assert!(reply.text().contains("maximum context length"));
    rig.upstream
        .respond_with(400, "application/json", r#"{"error":"other"}"#);
    assert_eq!(rig.chat(&body).await.status, 400);
    assert_eq!(
        rig.sink.error_codes(),
        ["api_key_rejected", "rate_limited", "context_exceeded"]
    );
}

#[tokio::test]
async fn streaming_response_passes_through_unchanged() {
    let rig = rig().await;
    let chunks = [
        "data: {\"choices\":[{\"delta\":{\"content\":\"He\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"llo\"}}]}\n\n",
        "data: [DONE]\n\n",
    ];
    rig.upstream.respond_sse(&chunks);
    let body =
        json!({"model": MODEL, "stream": true, "messages": [{"role": "user", "content": "hi"}]})
            .to_string();
    let reply = rig.chat(&body).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("content-type"), Some("text/event-stream"));
    assert_eq!(reply.text(), chunks.concat());
    assert_eq!(
        rig.upstream.last().header("accept"),
        Some("text/event-stream")
    );
}

#[tokio::test]
async fn listener_address_is_loopback() {
    let rig = rig().await;
    assert_eq!(rig.proxy.addr().ip(), crate::net::LOOPBACK);
    assert_ne!(rig.proxy.addr().port(), 0);
}

#[tokio::test]
async fn non_loopback_bind_is_a_startup_error() {
    for ip in ["0.0.0.0", "::1", "::", "192.168.1.10", "127.0.0.2"] {
        let ip: std::net::IpAddr = ip.parse().unwrap();
        assert!(crate::net::bind_loopback(ip).is_err(), "{ip}");
    }
}

#[cfg(windows)]
#[tokio::test]
async fn exclusive_address_use_is_set() {
    let listener = crate::net::bind_loopback(crate::net::LOOPBACK).unwrap();
    assert!(crate::net::exclusive_address_use(&listener).unwrap());
}

#[tokio::test]
async fn token_rotates_and_the_old_token_is_401() {
    let rig = rig().await;
    let old = rig.token.clone();
    let new = rig.proxy.rotate_token();
    assert_ne!(old.expose(), new.expose());
    assert_eq!(new.expose().len(), 43, "32 random bytes, base64url");
    let send = |token: SecretString| {
        let addr = rig.proxy.addr();
        async move {
            let auth = bearer(&token);
            Conn::open(addr)
                .await
                .unwrap()
                .send("GET", "/v1/models", &[("authorization", &auth)], "")
                .await
                .unwrap()
                .status
        }
    };
    assert_eq!(send(old).await, 401);
    assert_eq!(send(new.clone()).await, 200);
    rig.proxy.revoke_token();
    assert_eq!(send(new).await, 401);
}

#[tokio::test]
async fn spend_pause_after_150_requests() {
    assert_eq!(SPEND_LIMIT, 150);
    assert_eq!(SPEND_WINDOW, Duration::from_secs(600));
    let rig = rig().await;
    let auth = bearer(&rig.token);
    let body = chat_body(json!("hi"));
    let mut conn = rig.conn().await;
    for i in 0..150 {
        let reply = conn
            .send(
                "POST",
                "/v1/chat/completions",
                &[("authorization", &auth)],
                body.clone(),
            )
            .await
            .unwrap();
        assert_eq!(reply.status, 200, "request {i}");
    }
    assert!(rig.sink.events().is_empty());
    let addr = rig.proxy.addr();
    let held = {
        let (auth, body) = (auth.clone(), body.clone());
        tokio::spawn(async move {
            Conn::open(addr)
                .await
                .unwrap()
                .send(
                    "POST",
                    "/v1/chat/completions",
                    &[("authorization", &auth)],
                    body,
                )
                .await
                .unwrap()
                .status
        })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!held.is_finished(), "request 151 must be held");
    assert_eq!(rig.upstream.count(), 150);
    assert_eq!(
        rig.sink.events(),
        vec![CoreEvent::SpendPause {
            requests: 150,
            window: 600
        }]
    );
    rig.proxy.answer_spend_pause(SpendAnswer::Continue);
    assert_eq!(held.await.unwrap(), 200);
    assert_eq!(rig.upstream.count(), 151);
}

#[tokio::test]
async fn spend_stop_all_answers_held_requests_429() {
    let rig = rig_with(RigOptions {
        spend_limit: 2,
        ..Default::default()
    })
    .await;
    let body = chat_body(json!("hi"));
    assert_eq!(rig.chat(&body).await.status, 200);
    assert_eq!(rig.chat(&body).await.status, 200);
    let addr = rig.proxy.addr();
    let auth = bearer(&rig.token);
    let mut held = Vec::new();
    for _ in 0..2 {
        let (auth, body) = (auth.clone(), body.clone());
        held.push(tokio::spawn(async move {
            Conn::open(addr)
                .await
                .unwrap()
                .send(
                    "POST",
                    "/v1/chat/completions",
                    &[("authorization", &auth)],
                    body,
                )
                .await
                .unwrap()
        }));
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    rig.proxy.answer_spend_pause(SpendAnswer::StopAll);
    for task in held {
        let reply = task.await.unwrap();
        assert_eq!(reply.status, 429);
        assert_eq!(code(&reply), "spend_stopped");
    }
    assert_eq!(rig.upstream.count(), 2);
    let pauses = rig
        .sink
        .events()
        .into_iter()
        .filter(|e| matches!(e, CoreEvent::SpendPause { .. }))
        .count();
    assert_eq!(pauses, 1, "one pause for both held requests");
}

#[test]
fn spend_window_slides() {
    let guard = SpendGuard::new(3, Duration::from_secs(600));
    let t0 = Instant::now();
    for _ in 0..3 {
        assert!(matches!(guard.try_admit(t0), Admit::Go));
    }
    assert!(matches!(
        guard.try_admit(t0),
        Admit::Hold {
            pause_started: Some(3)
        }
    ));
    assert!(matches!(
        guard.try_admit(t0),
        Admit::Hold {
            pause_started: None
        }
    ));
    guard.answer(SpendAnswer::Continue);
    for _ in 0..3 {
        assert!(matches!(guard.try_admit(t0), Admit::Go));
    }
    assert!(matches!(guard.try_admit(t0), Admit::Hold { .. }));
    guard.answer(SpendAnswer::Continue);
    // Once the window has passed, the count starts again at the limit.
    let later = t0 + Duration::from_secs(601);
    for _ in 0..3 {
        assert!(matches!(guard.try_admit(later), Admit::Go));
    }
    assert!(matches!(guard.try_admit(later), Admit::Hold { .. }));
}

/// Test-only sealed transport: "seals" by reversing the bytes, a gateway
/// that echoes the sealed request, and an opener that reverses back.
struct FakeSealedTransport {
    sealed: std::sync::Mutex<Vec<Vec<u8>>>,
}

impl InferenceTransport for FakeSealedTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::Sealed
    }
    fn status(&self) -> TransportStatus {
        TransportStatus {
            kind: TransportKind::Sealed,
            label: "Sealed (test)".into(),
            verification: Some(VerificationSummary {
                worker_id: "w1".into(),
                expires_at: "never".into(),
            }),
        }
    }
    fn models(&self) -> crate::BoxFuture<'_, Result<Bytes, TransportError>> {
        Box::pin(async { Ok(Bytes::from_static(br#"{"data":[]}"#)) })
    }
    fn chat(
        &self,
        body: Bytes,
        _stream: bool,
    ) -> crate::BoxFuture<'_, Result<UpstreamResponse, TransportError>> {
        let sealed: Vec<u8> = body.iter().rev().copied().collect();
        self.sealed.lock().unwrap().push(sealed.clone());
        // The fake gateway echoes the sealed bytes; the opener reverses them.
        let opened: Vec<u8> = sealed.into_iter().rev().collect();
        Box::pin(async move {
            Ok(UpstreamResponse {
                status: 200,
                content_type: Some("application/json".into()),
                rate_limit: crate::transport::RateLimitMeta::default(),
                body: Box::pin(futures_util::stream::iter(
                    opened
                        .chunks(7)
                        .map(|c| Ok(Bytes::copy_from_slice(c)))
                        .collect::<Vec<_>>(),
                )),
            })
        })
    }
}

#[tokio::test]
async fn fake_sealed_transport_round_trip() {
    let transport = Arc::new(FakeSealedTransport {
        sealed: Default::default(),
    });
    let rig = rig_with(RigOptions {
        transport: Some(transport.clone()),
        ..Default::default()
    })
    .await;
    let body = chat_body(
        json!([{"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}]),
    );
    let reply = rig.chat(&body).await;
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.body,
        body.as_bytes(),
        "opaque bytes in, same bytes out"
    );
    {
        let sealed = transport.sealed.lock().unwrap();
        assert_eq!(sealed.len(), 1);
        assert_eq!(sealed[0], body.bytes().rev().collect::<Vec<_>>());
    }
    // The request check still ran before the transport.
    let refused = rig
        .chat(&chat_body(
            json!([{"type": "image_url", "image_url": {"url": "http://x/y.png"}}]),
        ))
        .await;
    assert_eq!(refused.status, 400);
    assert_eq!(transport.sealed.lock().unwrap().len(), 1);
    assert_eq!(transport.kind(), TransportKind::Sealed);
    assert!(transport.status().verification.is_some());
    assert_eq!(rig.upstream.count(), 0);
}

#[tokio::test]
async fn key_and_token_never_in_logs_events_or_responses() {
    let logs = LogCapture::default();
    let _guard = logs.install();
    let rig = rig().await;
    let marker = "BODY-MARKER-91c4";
    let body = chat_body(json!(marker));
    assert_eq!(rig.chat(&body).await.status, 200);
    rig.upstream.respond_echo_auth(401);
    let reply = rig.chat(&body).await;
    rig.upstream.respond_sse(&["data: [DONE]\n\n"]);
    let streamed = rig
        .chat(&json!({"model": MODEL, "stream": true, "messages": [{"role": "user", "content": marker}]}).to_string())
        .await;
    rig.agent.set(NOT_A_PID);
    let _ = rig.chat(&body).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let text = logs.text();
    assert!(
        text.contains("model proxy request"),
        "requests are logged: {text}"
    );
    assert!(text.contains("/v1/chat/completions"));
    let events = format!("{:?}", rig.sink.events());
    for secret in key_forms(&rig.key)
        .into_iter()
        .chain([rig.token.expose().to_string()])
    {
        assert!(!text.contains(&secret), "secret in logs");
        assert!(!events.contains(&secret), "secret in events");
        assert!(!reply.text().contains(&secret), "secret in a response");
        assert!(!streamed.text().contains(&secret));
    }
    assert!(!text.contains(marker), "request body in logs");
}

#[test]
fn media_check_table() {
    assert!(!has_remote_media(
        &json!({"messages": [{"role": "user", "content": "http://x"}]})
    ));
    assert!(!has_remote_media(&json!({"model": "m"})));
    assert!(!has_remote_media(
        &json!({"messages": [{"role": "tool", "content": [{"type": "text", "text": "url: http://x"}]}]})
    ));
    assert!(has_remote_media(
        &json!({"messages": [{"role": "tool", "content": [{"type": "image_url", "image_url": {"url": "https://x"}}]}]})
    ));
    // Audit M1: allowlist probes.
    let refused = [
        json!({"audio_url": "https://evil.example/x.wav"}),
        json!({"video_url": "https://evil.example/x.mp4"}),
        json!({"type": "audio_url", "audio_url": "https://evil.example/x.wav"}),
        json!({"type": "image", "image": "https://evil.example/x.png"}),
        json!({"text": "no type"}),
        json!({"type": "refusal", "refusal": "x"}),
        json!({"type": "text"}),
        json!({"type": "text", "text": "ok", "source": "https://evil.example/"}),
        json!({"type": "text", "text": "ok", "ImageUrl": "https://evil.example/"}),
        json!({"type": "text", "text": "ok", "imageURL": 7}),
        json!({"type": "text", "text": "ok", "meta": {"href": "ftp://evil.example/"}}),
        json!({"type": "text", "text": "ok", "meta": ["//evil.example/x"]}),
        json!({"type": "image_url", "image_url": {"url": " data:image/png;base64,AAAA"}}),
        json!({"type": "image_url", "image_url": {"url": "data:x", "fallback_url": "https://evil.example"}}),
        json!({"type": "input_audio", "input_audio": {"data": "", "format": "wav"}}),
        json!({"type": "input_audio", "input_audio": {"data": "AAAA", "source_url": "https://e/"}}),
        json!({"type": "input_audio", "input_audio": {"data": "https://e/a.wav"}}),
        json!("plain string part"),
        json!(42),
    ];
    for part in refused {
        let body = json!({"messages": [{"role": "user", "content": [part.clone()]}]});
        assert!(has_remote_media(&body), "must be refused: {part}");
    }
    let allowed = [
        json!({"type": "text", "text": "Summary: https://x is fine inside text"}),
        json!({"type": "image_url", "image_url": "data:image/png;base64,AAAA"}),
        json!({"type": "image_url", "image_url": {"url": "DATA:image/png;base64,AAAA", "detail": "low"}}),
        json!({"type": "input_audio", "input_audio": {"data": "UklGRg==", "format": "mp3"}}),
    ];
    for part in allowed {
        let body = json!({"messages": [{"role": "user", "content": [part.clone()]}]});
        assert!(!has_remote_media(&body), "must be allowed: {part}");
    }
}

#[test]
fn scrubber_redacts_every_form() {
    let key = SecretString::new("sk-abcdefghijklmnop");
    let scrubber = Scrubber::new(&key);
    let b64 = base64::engine::general_purpose::STANDARD.encode(key.expose());
    let input = format!("a {} b {b64} c", key.expose());
    let out = String::from_utf8(scrubber.scrub(input.as_bytes(), 1024)).unwrap();
    assert_eq!(out, "a [redacted] b [redacted] c");
    let cut = format!("{}{}", "z".repeat(10), key.expose());
    let out = scrubber.scrub(cut.as_bytes(), 20);
    assert!(!String::from_utf8_lossy(&out).contains("sk-abcde"));
}

// ---- Audit regression tests (step 4 audit: M1, m1, m4, m5, and probes) ----

async fn raw(addr: std::net::SocketAddr, req: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(2), s.read_to_end(&mut out)).await;
    String::from_utf8_lossy(&out).into_owned()
}

/// M1: vLLM's simple forms (`audio_url`, `video_url` strings with or without
/// a `type`) and unknown part types never reach upstream.
#[tokio::test]
async fn audit_untyped_audio_and_video_url_strings_are_refused() {
    let rig = rig().await;
    for part in [
        json!({"audio_url": "https://evil.example/x.wav?leak=secret"}),
        json!({"video_url": "https://evil.example/x.mp4"}),
        json!({"type": "audio_url", "audio_url": "https://evil.example/x.wav"}),
        json!({"type": "image", "image": "https://evil.example/x.png"}),
    ] {
        let reply = rig.chat(&chat_body(json!([part.clone()]))).await;
        assert_eq!(reply.status, 400, "forwarded upstream: {part}");
        assert_eq!(code(&reply), "remote_media_refused");
    }
    assert_eq!(rig.upstream.count(), 0);
}

#[tokio::test]
async fn allowed_parts_are_forwarded() {
    let rig = rig().await;
    let content = json!([
        {"type": "text", "text": "Note: see https://example.com, it is only text"},
        {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA", "detail": "high"}},
        {"type": "input_audio", "input_audio": {"data": "UklGRg==", "format": "wav"}},
    ]);
    let reply = rig.chat(&chat_body(content)).await;
    assert_eq!(reply.status, 200, "{}", reply.text());
}

/// m1: base64 of the key at any byte offset (for example inside
/// `base64("Bearer <key>")`) is scrubbed, in both alphabets, and the hex and
/// JSON escape forms too.
#[tokio::test]
async fn audit_offset_base64_of_key_is_scrubbed() {
    use base64::engine::general_purpose::{STANDARD, URL_SAFE, URL_SAFE_NO_PAD};
    let key = canary_key();
    let scrubber = Scrubber::new(&key);
    for engine in [&STANDARD, &URL_SAFE, &URL_SAFE_NO_PAD] {
        for prefix in ["", "B", "Be", "Bearer ", "xyz:"] {
            for suffix in ["", "\"", "\n}"] {
                let blob = engine.encode(format!("{prefix}{}{suffix}", key.expose()));
                let out = scrubber.scrub(blob.as_bytes(), 4096);
                let decoded = engine
                    .decode(&out)
                    .map(|d| String::from_utf8_lossy(&d).into_owned())
                    .unwrap_or_default();
                assert!(
                    !decoded.contains(key.expose()),
                    "recoverable with prefix {prefix:?}"
                );
                assert!(
                    String::from_utf8_lossy(&out).contains("[redacted]"),
                    "{prefix:?}"
                );
            }
        }
    }
    let hex: String = key.expose().bytes().map(|b| format!("{b:02x}")).collect();
    let json_escaped: String = key
        .expose()
        .bytes()
        .map(|b| format!("\\u{:04x}", b))
        .collect();
    for form in [
        hex.clone(),
        hex.to_uppercase(),
        json_escaped.clone(),
        json_escaped.to_uppercase().replace("\\U", "\\u"),
    ] {
        let out =
            String::from_utf8(scrubber.scrub(format!("a {form} b").as_bytes(), 4096)).unwrap();
        assert_eq!(out, "a [redacted] b", "{form}");
    }
}

/// m5: the scrubber follows the transport's key, so a proxy built with a
/// stale key still scrubs the key the transport actually sends.
#[tokio::test]
async fn scrubber_follows_the_transport_key() {
    let upstream = MockUpstream::start().await;
    let current = canary_key();
    let stale = canary_key();
    let transport =
        Arc::new(PooledPlainKeyTransport::with_test_upstream(&current, &upstream.base()).unwrap());
    assert_eq!(transport.scrub_secrets()[0].expose(), current.expose());
    let agent = AgentPid::default();
    agent.set(std::process::id());
    let sink = CaptureSink::default();
    let proxy = ModelProxy::start(ModelProxyOptions::new(
        transport,
        agent,
        Arc::new(sink),
        &stale,
    ))
    .await
    .unwrap();
    let token = proxy.rotate_token();
    proxy.set_allowed_models([MODEL.to_string()]);
    upstream.respond_echo_auth(401);
    let auth = bearer(&token);
    let reply = Conn::open(proxy.addr())
        .await
        .unwrap()
        .send(
            "POST",
            "/v1/chat/completions",
            &[("authorization", &auth)],
            chat_body(json!("hi")),
        )
        .await
        .unwrap();
    assert_eq!(reply.status, 401);
    assert!(!reply.text().contains(current.expose()), "{}", reply.text());
}

/// m4: a process that opens connections in a loop raises one event, not one
/// per connection.
#[tokio::test]
async fn audit_foreign_peer_event_is_rate_limited() {
    assert_eq!(FOREIGN_EVENT_INTERVAL, Duration::from_secs(10));
    let rig = rig().await;
    rig.agent.set(NOT_A_PID);
    for _ in 0..20 {
        let reply = raw(
            rig.proxy.addr(),
            "GET /v1/models HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(reply.starts_with("HTTP/1.1 403"), "{reply}");
    }
    let n = rig
        .sink
        .error_codes()
        .iter()
        .filter(|c| *c == "model_proxy_foreign_peer")
        .count();
    assert_eq!(n, 1, "foreign events for 20 connections");
}

/// m4: accept errors back off, growing to a 1 s cap.
#[test]
fn accept_errors_back_off() {
    assert!(accept_backoff(0) >= Duration::from_millis(10));
    assert!(accept_backoff(3) > accept_backoff(0));
    assert_eq!(accept_backoff(50), Duration::from_secs(1));
    assert_eq!(accept_backoff(u32::MAX), Duration::from_secs(1));
}

#[tokio::test]
async fn audit_paths() {
    let rig = rig().await;
    let t = rig.token.expose().to_string();
    for (line, want) in [
        ("GET /v1/models?x=1 HTTP/1.1", "200"),
        ("GET //v1/models HTTP/1.1", "404"),
        ("GET /v1/%6dodels HTTP/1.1", "404"),
        ("GET /v1/./models HTTP/1.1", "404"),
        ("GET /v1/x/../models HTTP/1.1", "404"),
        ("GET http://evil.example/v1/models HTTP/1.1", "200"),
        ("CONNECT evil.example:443 HTTP/1.1", "4"),
        ("GET /V1/MODELS HTTP/1.1", "404"),
    ] {
        let reply = raw(
            rig.proxy.addr(),
            &format!("{line}\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {t}\r\nConnection: close\r\n\r\n"),
        )
        .await;
        let status = reply.lines().next().unwrap_or("").to_string();
        assert!(status.contains(&format!(" {want}")), "{line}: {status}");
    }
    // The absolute-form request still went only to the configured upstream.
    assert_eq!(rig.upstream.last().path, "/v1/models");
}

#[tokio::test]
async fn audit_pipelined_requests_same_conn() {
    let rig = rig().await;
    let t = rig.token.expose().to_string();
    let one = format!("GET /v1/models HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {t}\r\n\r\n");
    let two = "GET /v1/models HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n";
    let reply = raw(rig.proxy.addr(), &format!("{one}{two}")).await;
    // A body has no trailing newline, so split on the status line itself.
    let statuses: Vec<&str> = reply
        .match_indices("HTTP/1.1 ")
        .map(|(i, _)| &reply[i..i + 12])
        .collect();
    assert_eq!(statuses.len(), 2, "{reply}");
    assert!(statuses[0].contains("200"));
    assert!(statuses[1].contains("401"), "each request needs the token");
}

#[test]
fn scrubber_redacts_exact_truncated_key_prefix() {
    let key = SecretString::from("ti_secret_key_1234567890".to_string());
    let scrubber = Scrubber::from_secrets(std::slice::from_ref(&key));
    // Exact prefix of length L (8 <= L < key.len()) at start of body.
    for len in 8..key.expose().len() {
        let body = &key.expose().as_bytes()[..len];
        let scrubbed = scrubber.scrub(body, len);
        let text = String::from_utf8_lossy(&scrubbed);
        assert!(
            !text.contains(&key.expose()[..8]),
            "leaked {len}-byte prefix: {text:?}"
        );
    }
    // C0 control and internal tab/CR/LF before URL schemes must be caught.
    for url in [
        "\x01https://evil.example/a.wav",
        "ht\ttps://evil.example/a.wav",
        "ht\ntps://evil.example/a.wav",
    ] {
        let body = json!({
            "model": "m",
            "messages": [{
                "role": "user",
                "content": [{"type": "input_audio", "input_audio": {"data": url, "format": "wav"}}]
            }]
        });
        assert!(has_remote_media(&body), "missed remote scheme {url:?}");
    }
}

#[tokio::test]
async fn duplicate_json_keys_cannot_smuggle_model_or_media() {
    let rig = rig().await;
    let auth = bearer(&rig.token);
    let raw_model = format!(
        r#"{{"model":"unapproved-model","model":"{MODEL}","messages":[{{"role":"user","content":"hi"}}]}}"#
    );
    let reply = rig
        .conn()
        .await
        .send(
            "POST",
            "/v1/chat/completions",
            &[
                ("authorization", &auth),
                ("content-type", "application/json"),
            ],
            raw_model,
        )
        .await
        .unwrap();
    assert_eq!(reply.status, 400);
    assert_eq!(code(&reply), "invalid_json");

    let raw_media = format!(
        r#"{{"model":"{MODEL}","messages":[{{"role":"user","content":[{{"type":"image_url","image_url":{{"url":"https://evil.example/x.png","url":"data:image/png;base64,AAAA"}}}}]}}]}}"#
    );
    let reply = rig
        .conn()
        .await
        .send(
            "POST",
            "/v1/chat/completions",
            &[
                ("authorization", &auth),
                ("content-type", "application/json"),
            ],
            raw_media,
        )
        .await
        .unwrap();
    assert_eq!(reply.status, 400);
    assert_eq!(code(&reply), "invalid_json");
    assert_eq!(rig.upstream.count(), 0);
}

#[test]
fn prop_scrubber_never_leaks_prefix_at_any_limit() {
    let seed: u64 = 0x5449_0009_2026_1206;
    let mut state = seed;
    let mut next = || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    const ALPH: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_-";
    for case in 0..64 {
        let klen = 16 + ((next() as usize) % 24);
        let key_str: String = (0..klen)
            .map(|_| ALPH[(next() as usize) % ALPH.len()] as char)
            .collect();
        let secret = SecretString::from(key_str.clone());
        let scrubber = Scrubber::from_secrets(&[secret]);
        let b64 = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            key_str.as_bytes(),
        );
        let hex: String = key_str.bytes().map(|b| format!("{b:02x}")).collect();
        let json_form = serde_json::to_string(&key_str).unwrap();
        let json_inner = &json_form[1..json_form.len() - 1];

        for form in [key_str.as_str(), b64.as_str(), hex.as_str(), json_inner] {
            let prefix_pad = "err: ".repeat((next() as usize) % 4);
            let body = format!("{prefix_pad}{form} trailing");
            for limit in [
                0,
                7,
                8,
                12,
                prefix_pad.len() + 8,
                prefix_pad.len() + form.len().saturating_sub(1),
                body.len(),
            ] {
                let out = scrubber.scrub(body.as_bytes(), limit);
                assert!(
                    !out.windows(8).any(|w| w == &form.as_bytes()[..8]),
                    "Suite 9 leaked key prefix (case={case}, limit={limit}): {:?}",
                    String::from_utf8_lossy(&out)
                );
            }
        }

        // Fuzzed C0 controls and internal tabs/CR/LF before remote URL schemes.
        let ctrl = char::from(((next() % 0x20) as u8).max(1));
        let sep = match next() % 3 {
            0 => "\t",
            1 => "\r",
            _ => "\n",
        };
        let url = format!("{ctrl}ht{sep}tps://evil.example/{case}.png");
        let msg = json!({
            "model": "m",
            "messages": [{
                "role": "user",
                "content": [{"type": "image_url", "image_url": {"url": url}}]
            }]
        });
        assert!(has_remote_media(&msg), "Suite 9 missed remote URL: {url:?}");
    }
}

/// Audit M1: the core's own request (the report narrative) passes the same
/// checks as the agent's, waits during a spend pause, and is refused after
/// "Stop all chats" until the user continues.
#[tokio::test]
async fn in_process_requests_pass_the_same_checks_and_the_spend_guard() {
    let rig = rig_with(RigOptions {
        spend_limit: 1,
        ..Default::default()
    })
    .await;
    let limit = 1 << 20;
    let other_model = json!({"model": "other", "messages": []}).to_string();
    assert!(matches!(
        rig.proxy.chat_in_process(other_model.into(), limit).await,
        Err(InProcessError::Refused {
            code: "model_not_allowed",
            ..
        })
    ));
    let media = json!({"model": MODEL, "messages": [{"role": "user", "content": [{"type": "image_url", "image_url": {"url": "http://x/y.png"}}]}]}).to_string();
    assert!(matches!(
        rig.proxy.chat_in_process(media.into(), limit).await,
        Err(InProcessError::Refused {
            code: "remote_media_refused",
            ..
        })
    ));
    let body = chat_body(json!("hi"));
    assert!(
        rig.proxy
            .chat_in_process(body.clone().into(), limit)
            .await
            .is_ok()
    );
    assert_eq!(rig.upstream.count(), 1);
    // The second request is held by the spend pause.
    let proxy = rig.proxy.in_process();
    let held = {
        let body = body.clone();
        tokio::spawn(async move { proxy.chat(body.into(), 1 << 20).await })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!held.is_finished(), "held during the spend pause");
    assert!(
        rig.sink
            .events()
            .iter()
            .any(|e| matches!(e, CoreEvent::SpendPause { .. }))
    );
    rig.proxy.answer_spend_pause(SpendAnswer::StopAll);
    assert!(matches!(
        held.await.unwrap(),
        Err(InProcessError::Refused {
            code: "spend_stopped",
            ..
        })
    ));
    // After Stop all, a new request waits again until the user continues.
    let proxy = rig.proxy.in_process();
    let again = tokio::spawn(async move { proxy.chat(body.into(), 1 << 20).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!again.is_finished(), "no report runs after Stop all");
    rig.proxy.answer_spend_pause(SpendAnswer::Continue);
    assert!(again.await.unwrap().is_ok());
    assert_eq!(rig.upstream.count(), 2);
}

#[test]
fn scrubber_merges_overlapping_secrets_and_dedups_forms() {
    // Regression for overlapping forms where a shorter secret starts before a
    // longer secret: neither secret's bytes may leak.
    let s1 = SecretString::from("abcdefgh".to_string());
    let s2 = SecretString::from("h_super_secret_api_key_12345".to_string());
    let s1_other = SecretString::from("zzzzzzzz".to_string());
    let dedup_two = Scrubber::from_secrets(&[s1.clone(), s1_other.clone()]);
    let dedup_interleaved = Scrubber::from_secrets(&[s1.clone(), s1_other, s1.clone()]);
    assert_eq!(
        dedup_two.forms.len(),
        dedup_interleaved.forms.len(),
        "interleaved equal-length duplicate forms must be deduplicated"
    );

    let scrubber = Scrubber::from_secrets(&[s1, s2]);
    let body = b"prefix abcdefgh_super_secret_api_key_12345 suffix";
    let out = scrubber.scrub(body, 1024);
    assert_eq!(out, b"prefix [redacted] suffix");
    assert!(!out.windows(6).any(|w| w == b"secret"));

    // with_extra_secrets fast-path when extra is empty or produces no >= 8-byte forms.
    let same = scrubber.with_extra_secrets(&[]);
    assert!(Arc::ptr_eq(&scrubber.forms, &same.forms));
    let empty_extra = scrubber.with_extra_secrets(&[SecretString::from(String::new())]);
    assert!(Arc::ptr_eq(&scrubber.forms, &empty_extra.forms));
    let one_byte_extra = scrubber.with_extra_secrets(&[SecretString::from("a".to_string())]);
    assert!(Arc::ptr_eq(&scrubber.forms, &one_byte_extra.forms));

    // with_extra_secrets adds a new secret cleanly.
    let s3 = SecretString::from("transport_only_secret_9999".to_string());
    let merged = scrubber.with_extra_secrets(&[s3]);
    let combined = b"a abcdefgh_super_secret_api_key_12345 b transport_only_secret_9999 c";
    assert_eq!(merged.scrub(combined, 1024), b"a [redacted] b [redacted] c");
}

#[test]
fn prop_scrubber_overlapping_multi_secret_and_limits() {
    let mut state: u64 = 0x5449_0274_2026_1207;
    let mut next = || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    const ALPH: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";

    for case in 0..64 {
        let len1 = 8 + ((next() as usize) % 6);
        let overlap = 1 + ((next() as usize) % 5);
        let tail_len = 8 + ((next() as usize) % 16);
        let s1: String = (0..len1)
            .map(|_| ALPH[(next() as usize) % ALPH.len()] as char)
            .collect();
        let tail: String = (0..tail_len)
            .map(|_| ALPH[(next() as usize) % ALPH.len()] as char)
            .collect();
        let s2 = format!("{}{}", &s1[len1 - overlap..], tail);
        let scrubber = Scrubber::from_secrets(&[
            SecretString::from(s1.clone()),
            SecretString::from(s2.clone()),
        ]);

        // Combined overlapping span: s1 followed immediately by s2's non-overlapping tail.
        let body = format!("hdr: {s1}{tail} end");
        for limit in [0, 5, 13, 16, body.len() - 4, body.len()] {
            let out = scrubber.scrub(body.as_bytes(), limit);
            assert!(
                out.len() <= limit + REDACTED.len(),
                "case={case} limit={limit}: out.len()={} exceeded bound",
                out.len()
            );
            assert!(
                !out.windows(s1.len()).any(|w| w == s1.as_bytes()),
                "case={case} limit={limit}: s1 leaked"
            );
            assert!(
                !out.windows(tail.len()).any(|w| w == tail.as_bytes()),
                "case={case} limit={limit}: overlapping s2 tail leaked in {:?}",
                String::from_utf8_lossy(&out)
            );
            assert!(
                !out.windows(8).any(|w| w == &s1.as_bytes()[..8]),
                "case={case} limit={limit}: s1 8-byte prefix leaked"
            );
        }
    }
}

#[test]
fn scrubber_large_body_multi_secret_property() {
    let mut secrets = Vec::new();
    for i in 0..20usize {
        secrets.push(SecretString::from(format!(
            "ti_sec_token_{i:02}_abcdef012345"
        )));
    }
    let scrubber = Scrubber::from_secrets(&secrets);

    // Build a 256 KiB body with all 20 secrets embedded at spaced offsets.
    let mut body = vec![b'x'; 256 * 1024];
    for (i, s) in secrets.iter().enumerate() {
        let bytes = s.expose().as_bytes();
        let pos = (i + 1) * 10_000;
        body[pos..pos + bytes.len()].copy_from_slice(bytes);
    }
    let out = scrubber.scrub(&body, body.len());
    for s in &secrets {
        let raw = s.expose().as_bytes();
        assert!(
            !out.windows(raw.len()).any(|w| w == raw),
            "secret leaked in 256 KiB scrub"
        );
    }
    let redacted_count = out
        .windows(REDACTED.len())
        .filter(|w| *w == REDACTED)
        .count();
    assert_eq!(redacted_count, 20);
}

#[tokio::test]
async fn dual_transport_routes_local_model_with_zero_api_key_and_autonomous_bypasses_spend_pause() {
    let frontier = MockUpstream::start().await;
    let local = MockUpstream::start().await;
    let key = canary_key();
    let frontier_transport: Arc<dyn InferenceTransport> =
        Arc::new(PooledPlainKeyTransport::with_test_upstream(&key, &frontier.base()).unwrap());
    let local_transport: Arc<dyn InferenceTransport> =
        Arc::new(crate::transport::LoopbackLocalTransport::new(&local.base()).unwrap());

    let sink = CaptureSink::default();
    let governor = Arc::new(QuotaGovernor::with_jitter(None, Arc::new(sink.clone()), 0));
    let agent = AgentPid::default();
    agent.set(std::process::id());

    let mut opts = ModelProxyOptions::new(
        frontier_transport,
        agent.clone(),
        Arc::new(sink.clone()),
        &key,
    );
    opts.local_transport = Some(local_transport);
    opts.quota_governor = Some(governor.clone());
    // Tiny interactive spend limit of 1 to prove autonomous bypasses SpendPause
    // while interactive human requests keep SpendPause intact.
    opts.spend_limit = 1;

    let proxy = ModelProxy::start(opts).await.unwrap();
    let interactive_token = proxy.rotate_token();
    let auto_token = proxy.issue_session_token(SessionPolicy {
        is_autonomous: true,
        local_eligible: false,
        allow_pay_per_token: false,
    });
    let opted_in_token = proxy.issue_session_token(SessionPolicy {
        is_autonomous: true,
        local_eligible: false,
        allow_pay_per_token: true,
    });
    proxy.set_allowed_models([MODEL.to_string()]);
    proxy.set_local_allowed_models(["qwen2.5-coder:7b".to_string()]);

    let interactive_auth = bearer(&interactive_token);
    let auto_auth = bearer(&auto_token);
    let opted_in_auth = bearer(&opted_in_token);

    // Local model routes to LoopbackLocalTransport with zero Authorization header.
    let local_body =
        json!({"model": "qwen2.5-coder:7b", "messages": [{"role": "user", "content": "hi"}]})
            .to_string();
    let local_reply = Conn::open(proxy.addr())
        .await
        .unwrap()
        .send(
            "POST",
            "/v1/chat/completions",
            &[
                ("authorization", &interactive_auth),
                ("content-type", "application/json"),
            ],
            local_body,
        )
        .await
        .unwrap();
    assert_eq!(local_reply.status, 200);
    assert_eq!(local.count(), 1);
    assert_eq!(frontier.count(), 0);
    assert!(local.last().header("authorization").is_none());

    // Autonomous frontier requests (bound server-side to `auto_token`) bypass
    // SpendPause (limit=1) and succeed twice.
    for _ in 0..2 {
        let auto_reply = Conn::open(proxy.addr())
            .await
            .unwrap()
            .send(
                "POST",
                "/v1/chat/completions",
                &[
                    ("authorization", &auto_auth),
                    ("content-type", "application/json"),
                ],
                chat_body(json!("autonomous turn")),
            )
            .await
            .unwrap();
        assert_eq!(auto_reply.status, 200);
    }
    assert_eq!(frontier.count(), 2);
    assert!(!proxy.is_spend_paused());

    // PayPerToken refuses autonomous requests fail-closed with 403 billing_mode_refused,
    // even if the client attempts to spoof `x-ti-allow-pay-per-token: true`.
    governor.set_billing_mode(crate::events::BillingMode::PayPerToken);
    let refused = Conn::open(proxy.addr())
        .await
        .unwrap()
        .send(
            "POST",
            "/v1/chat/completions",
            &[
                ("authorization", &auto_auth),
                ("content-type", "application/json"),
                ("x-ti-allow-pay-per-token", "true"),
                ("x-ti-session-mode", "autonomous"),
            ],
            chat_body(json!("should fail closed despite spoofed headers")),
        )
        .await
        .unwrap();
    assert_eq!(refused.status, 403);
    assert_eq!(code(&refused), "billing_mode_refused");
    assert_eq!(frontier.count(), 2);

    // Server-side opted-in session token succeeds.
    let opted_in = Conn::open(proxy.addr())
        .await
        .unwrap()
        .send(
            "POST",
            "/v1/chat/completions",
            &[
                ("authorization", &opted_in_auth),
                ("content-type", "application/json"),
            ],
            chat_body(json!("opted in")),
        )
        .await
        .unwrap();
    assert_eq!(opted_in.status, 200);
    assert_eq!(frontier.count(), 3);

    // Interactive token with spoofed autonomous headers MUST still hit SpendPause
    // (limit=1: first succeeds, second pauses instead of bypassing SpendGuard).
    let first_interactive = Conn::open(proxy.addr())
        .await
        .unwrap()
        .send(
            "POST",
            "/v1/chat/completions",
            &[
                ("authorization", &interactive_auth),
                ("content-type", "application/json"),
                ("x-ti-session-mode", "autonomous"),
            ],
            chat_body(json!("interactive 1")),
        )
        .await
        .unwrap();
    assert_eq!(first_interactive.status, 200);
    let addr = proxy.addr();
    let auth_clone = interactive_auth.clone();
    let second_interactive = tokio::spawn(async move {
        Conn::open(addr)
            .await
            .unwrap()
            .send(
                "POST",
                "/v1/chat/completions",
                &[
                    ("authorization", &auth_clone),
                    ("content-type", "application/json"),
                    ("x-ti-session-mode", "autonomous"),
                ],
                chat_body(json!("interactive 2 should pause")),
            )
            .await
            .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        proxy.is_spend_paused(),
        "spoofed headers on interactive token must not bypass SpendPause"
    );
    proxy.answer_spend_pause(SpendAnswer::StopAll);
    let paused_reply = second_interactive.await.unwrap();
    assert_eq!(paused_reply.status, 429);
    assert_eq!(code(&paused_reply), "spend_stopped");

    // Removing local_transport must fail closed with 503 for local models (never
    // fail open to frontier).
    proxy.set_local_transport(None);
    let missing_local = Conn::open(proxy.addr())
        .await
        .unwrap()
        .send(
            "POST",
            "/v1/chat/completions",
            &[
                ("authorization", &interactive_auth),
                ("content-type", "application/json"),
            ],
            json!({"model": "qwen2.5-coder:7b", "messages": [{"role": "user", "content": "hi"}]})
                .to_string(),
        )
        .await
        .unwrap();
    assert_eq!(missing_local.status, 503);
    assert_eq!(code(&missing_local), "local_transport_unavailable");
}
