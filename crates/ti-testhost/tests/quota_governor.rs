//! RFC-1 Ticket L1 integration check (`it_quota_429_sleep`):
//! injects a scripted `HTTP 429` with `Retry-After: 2`, verifies zero upstream
//! retries occur during the 2-second sleep, verifies a local-eligible job
//! executes immediately via `LoopbackLocalTransport` with zero API key header,
//! verifies frontier resumes cleanly after 2 seconds, verifies non-loopback
//! host refusal and `BillingMode::CodingPlan` fail-closed enforcement, and
//! prints `PASS`.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use ti_core::clock;
use ti_core::egress::peer::AgentPid;
use ti_core::events::{BillingMode, ChannelSink, CoreEvent};
use ti_core::model_proxy::{ModelProxy, ModelProxyOptions, SessionPolicy};
use ti_core::quota_governor::{PacingStatus, QuotaGovernor};
use ti_core::secret::SecretString;
use ti_core::transport::{
    InferenceTransport, LoopbackLocalTransport, PooledPlainKeyTransport, TransportError,
};
use url::Url;

const FRONTIER_MODEL: &str = "ti-frontier-mock";
const LOCAL_MODEL: &str = "qwen2.5-coder:7b";

#[derive(Debug, Clone)]
struct RecordedCall {
    at_ms: u64,
    auth: Option<String>,
    body: Value,
}

async fn start_scripted_frontier_429(
    retry_after_secs: u64,
) -> (
    SocketAddr,
    Arc<Mutex<Vec<RecordedCall>>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let calls: Arc<Mutex<Vec<RecordedCall>>> = Arc::new(Mutex::new(Vec::new()));
    let counter = Arc::new(AtomicUsize::new(0));
    let calls_srv = calls.clone();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                continue;
            };
            let calls = calls_srv.clone();
            let counter = counter.clone();
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |req: Request<Incoming>| {
                    let calls = calls.clone();
                    let counter = counter.clone();
                    async move {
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
                        let body = serde_json::from_slice(&raw).unwrap_or(Value::Null);
                        let idx = counter.fetch_add(1, Ordering::SeqCst);
                        calls.lock().unwrap().push(RecordedCall {
                            at_ms: clock::now_millis(),
                            auth,
                            body,
                        });
                        if idx == 0 {
                            let resp = Response::builder()
                                .status(429)
                                .header("content-type", "application/json")
                                .header("retry-after", retry_after_secs.to_string())
                                .header("x-ratelimit-remaining-requests", "0")
                                .body(Full::new(Bytes::from_static(
                                    br#"{"error":{"message":"rate limited"}}"#,
                                )))
                                .unwrap();
                            Ok::<_, Infallible>(resp)
                        } else {
                            let resp = Response::builder()
                                .status(200)
                                .header("content-type", "application/json")
                                .header("x-ratelimit-remaining-requests", "99")
                                .body(Full::new(Bytes::from_static(
                                    br#"{"id":"frontier-ok","object":"chat.completion","choices":[]}"#,
                                )))
                                .unwrap();
                            Ok::<_, Infallible>(resp)
                        }
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    (addr, calls, handle)
}

async fn start_local_ollama_mock() -> (
    SocketAddr,
    Arc<Mutex<Vec<RecordedCall>>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let calls: Arc<Mutex<Vec<RecordedCall>>> = Arc::new(Mutex::new(Vec::new()));
    let calls_srv = calls.clone();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                continue;
            };
            let calls = calls_srv.clone();
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |req: Request<Incoming>| {
                    let calls = calls.clone();
                    async move {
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
                        let body = serde_json::from_slice(&raw).unwrap_or(Value::Null);
                        calls.lock().unwrap().push(RecordedCall {
                            at_ms: clock::now_millis(),
                            auth,
                            body,
                        });
                        let resp = Response::builder()
                            .status(200)
                            .header("content-type", "application/json")
                            .body(Full::new(Bytes::from_static(
                                br#"{"id":"local-ok","object":"chat.completion","choices":[]}"#,
                            )))
                            .unwrap();
                        Ok::<_, Infallible>(resp)
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    (addr, calls, handle)
}

async fn post_proxy(
    addr: SocketAddr,
    token: &SecretString,
    extra_headers: &[(&str, &str)],
    body: String,
) -> (u16, String) {
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder = Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("host", addr.to_string())
        .header("authorization", format!("Bearer {}", token.expose()))
        .header("content-type", "application/json");
    for (k, v) in extra_headers {
        builder = builder.header(*k, *v);
    }
    let req = builder.body(Full::new(Bytes::from(body))).unwrap();
    let resp = sender.send_request(req).await.unwrap();
    let status = resp.status().as_u16();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_quota_429_sleep() {
    // Failure-case guard 1: LoopbackLocalTransport must refuse non-loopback hosts.
    for bad in [
        "http://example.com/v1",
        "http://localhost:11434/v1",
        "http://169.254.169.254/latest/meta-data",
        "http://0.0.0.0:11434/v1",
    ] {
        let err = LoopbackLocalTransport::new(&Url::parse(bad).unwrap()).err();
        assert!(
            matches!(err, Some(TransportError::Refused(_))),
            "LoopbackLocalTransport must refuse {bad}"
        );
    }

    let (frontier_addr, frontier_calls, frontier_task) = start_scripted_frontier_429(2).await;
    let (local_addr, local_calls, local_task) = start_local_ollama_mock().await;

    let frontier_url = Url::parse(&format!("http://{frontier_addr}/v1")).unwrap();
    let local_url = Url::parse(&format!("http://{local_addr}/v1")).unwrap();

    let api_key = SecretString::new("ti-test-canary-secret-key-0001".to_string());
    let frontier_transport: Arc<dyn InferenceTransport> =
        Arc::new(PooledPlainKeyTransport::with_test_upstream(&api_key, &frontier_url).unwrap());
    let local_transport: Arc<dyn InferenceTransport> =
        Arc::new(LoopbackLocalTransport::new(&local_url).unwrap());

    let dir = tempfile::tempdir().unwrap();
    let state_path = dir.path().join("quota-state.json");
    let (sink, mut rx) = ChannelSink::new();
    let governor = Arc::new(QuotaGovernor::with_jitter(
        Some(state_path.clone()),
        Arc::new(sink.clone()),
        0,
    ));

    let agent = AgentPid::default();
    agent.set(std::process::id());
    let mut opts = ModelProxyOptions::new(frontier_transport, agent, Arc::new(sink), &api_key);
    opts.local_transport = Some(local_transport);
    opts.quota_governor = Some(governor.clone());

    let proxy = ModelProxy::start(opts).await.unwrap();
    let _interactive_token = proxy.rotate_token();
    let auto_token = proxy.issue_session_token(SessionPolicy {
        is_autonomous: true,
        local_eligible: false,
        allow_pay_per_token: false,
    });
    let local_eligible_token = proxy.issue_session_token(SessionPolicy {
        is_autonomous: true,
        local_eligible: true,
        allow_pay_per_token: false,
    });
    proxy.set_allowed_models([FRONTIER_MODEL.to_string()]);
    proxy.set_local_allowed_models([LOCAL_MODEL.to_string()]);

    let frontier_body = json!({
        "model": FRONTIER_MODEL,
        "messages": [{"role": "user", "content": "hello frontier"}]
    })
    .to_string();

    // 1. First frontier request triggers scripted HTTP 429 with Retry-After: 2.
    let (status1, _body1) = post_proxy(proxy.addr(), &auto_token, &[], frontier_body.clone()).await;
    assert_eq!(status1, 429, "first request must observe scripted 429");
    let reset_at_ms = governor
        .snapshot()
        .frontier_paused_until_ms
        .expect("governor must set frontier_paused_until_ms on 429");
    assert_eq!(frontier_calls.lock().unwrap().len(), 1);

    // 2. Spawn second frontier request immediately; it MUST sleep until reset_at_ms
    //    with ZERO upstream retries during the 2-second sleep.
    let proxy_addr = proxy.addr();
    let token_clone = auto_token.clone();
    let frontier_body_clone = frontier_body.clone();
    let frontier_resume_task = tokio::spawn(async move {
        post_proxy(proxy_addr, &token_clone, &[], frontier_body_clone).await
    });

    // 3. During the 2-second sleep, a local-eligible autonomous job must execute
    //    immediately via LoopbackLocalTransport with ZERO Authorization header
    //    and with its `"model"` rewritten to the configured local model.
    let local_started = tokio::time::Instant::now();
    let (local_status, local_body) = post_proxy(
        proxy.addr(),
        &local_eligible_token,
        &[],
        frontier_body.clone(),
    )
    .await;
    let local_elapsed = local_started.elapsed();
    assert_eq!(local_status, 200);
    assert!(local_body.contains("local-ok"));
    assert!(
        local_elapsed < Duration::from_millis(500),
        "local overflow must execute immediately during 429 sleep, took {local_elapsed:?}"
    );
    {
        let seen_local = local_calls.lock().unwrap();
        assert_eq!(seen_local.len(), 1);
        assert!(
            seen_local[0].auth.is_none(),
            "LoopbackLocalTransport must attach zero API key header"
        );
        assert_eq!(
            seen_local[0].body["model"].as_str(),
            Some(LOCAL_MODEL),
            "frontier-to-local overflow must rewrite model to configured local model"
        );
    }

    // Mid-sleep check: still zero second frontier request!
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        frontier_calls.lock().unwrap().len(),
        1,
        "zero upstream retries may hit mock_upstream before reset_at_ms"
    );

    // 4. Frontier resumes cleanly after the 2-second sleep.
    let (status2, body2) = tokio::time::timeout(Duration::from_secs(5), frontier_resume_task)
        .await
        .expect("frontier request must resume after 2s cooldown")
        .unwrap();
    assert_eq!(status2, 200);
    assert!(body2.contains("frontier-ok"));
    {
        let seen_frontier = frontier_calls.lock().unwrap();
        assert_eq!(seen_frontier.len(), 2);
        assert!(
            seen_frontier[1].at_ms >= reset_at_ms.saturating_sub(25),
            "second frontier request hit mock_upstream before reset_at_ms ({} < {})",
            seen_frontier[1].at_ms,
            reset_at_ms
        );
        assert_eq!(
            seen_frontier[1].auth.as_deref(),
            Some("Bearer ti-test-canary-secret-key-0001")
        );
    }

    // 5. Failure-case guard 2: CodingPlan exhausted must refuse pay-per-token
    //    fallback without explicit opt-in.
    governor.set_billing_mode(BillingMode::CodingPlan);
    governor.update_usage(1000, 1000, 1000, 5000, 1000, 20000, PacingStatus::Capped);
    let (refused_status, refused_body) =
        post_proxy(proxy.addr(), &auto_token, &[], frontier_body).await;
    assert_eq!(refused_status, 403);
    assert!(refused_body.contains("billing_mode_refused"));
    assert_eq!(
        frontier_calls.lock().unwrap().len(),
        2,
        "refused CodingPlan request must never hit upstream"
    );

    // Verify QuotaUpdated events were emitted and quota-state.json persisted.
    let mut saw_quota_event = false;
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev, CoreEvent::QuotaUpdated { .. }) {
            saw_quota_event = true;
        }
    }
    assert!(saw_quota_event, "expected CoreEvent::QuotaUpdated events");
    assert!(state_path.is_file(), "quota-state.json must be persisted");

    frontier_task.abort();
    local_task.abort();
    println!("PASS");
}
