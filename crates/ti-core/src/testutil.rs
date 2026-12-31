//! Test helpers: a mock upstream on loopback, an HTTP client for one
//! connection, event and log capture. Test builds only. Nothing here calls
//! the real Texas Inference API, and every key is a throwaway canary made
//! at run time.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use bytes::Bytes;
use http_body_util::BodyExt;
use hyper_util::rt::TokioIo;

use crate::events::{CoreEvent, EventSink};
use crate::secret::SecretString;

/// A fake API key, made fresh per test.
pub fn canary_key() -> SecretString {
    SecretString::new(format!(
        "ti-canary-key-{}",
        crate::secret::random_token(16).expose()
    ))
}

#[derive(Debug, Clone)]
pub struct SeenRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Bytes,
}

impl SeenRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Clone)]
enum Mode {
    Fixed {
        status: u16,
        content_type: String,
        body: String,
    },
    /// Answers `status` with the received `Authorization` in the body.
    EchoAuth { status: u16 },
    /// Server-sent events, one chunk per item.
    Sse(Vec<String>),
}

#[derive(Clone)]
struct MockState {
    seen: Arc<Mutex<Vec<SeenRequest>>>,
    mode: Arc<Mutex<Mode>>,
}

pub struct MockUpstream {
    addr: SocketAddr,
    state: MockState,
}

pub const MOCK_OK_BODY: &str = r#"{"id":"mock-1","object":"chat.completion","choices":[]}"#;

impl MockUpstream {
    pub async fn start() -> Self {
        let state = MockState {
            seen: Default::default(),
            mode: Arc::new(Mutex::new(Mode::Fixed {
                status: 200,
                content_type: "application/json".into(),
                body: MOCK_OK_BODY.into(),
            })),
        };
        let app = Router::new().fallback(handle).with_state(state.clone());
        let listener = crate::net::bind_loopback(crate::net::LOOPBACK).unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self { addr, state }
    }

    pub fn base(&self) -> url::Url {
        url::Url::parse(&format!("http://{}/v1", self.addr)).unwrap()
    }

    pub fn last(&self) -> SeenRequest {
        self.state
            .seen
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("upstream saw a request")
    }

    pub fn count(&self) -> usize {
        self.state.seen.lock().unwrap().len()
    }

    pub fn respond_with(&self, status: u16, content_type: &str, body: &str) {
        *self.state.mode.lock().unwrap() = Mode::Fixed {
            status,
            content_type: content_type.into(),
            body: body.into(),
        };
    }

    pub fn respond_echo_auth(&self, status: u16) {
        *self.state.mode.lock().unwrap() = Mode::EchoAuth { status };
    }

    pub fn respond_sse(&self, chunks: &[&str]) {
        *self.state.mode.lock().unwrap() =
            Mode::Sse(chunks.iter().map(|c| c.to_string()).collect());
    }
}

async fn handle(State(state): State<MockState>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let body = body
        .collect()
        .await
        .map(|b| b.to_bytes())
        .unwrap_or_default();
    let headers = header_list(&parts.headers);
    let auth = parts
        .headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    state.seen.lock().unwrap().push(SeenRequest {
        method: parts.method.to_string(),
        path: parts.uri.path().to_string(),
        headers,
        body,
    });
    let mode = state.mode.lock().unwrap().clone();
    match mode {
        Mode::Fixed {
            status,
            content_type,
            body,
        } => Response::builder()
            .status(StatusCode::from_u16(status).unwrap())
            .header("content-type", content_type)
            .header("x-upstream-secret-header", "must-not-pass")
            .body(Body::from(body))
            .unwrap(),
        Mode::EchoAuth { status } => Response::builder()
            .status(StatusCode::from_u16(status).unwrap())
            .header("content-type", "application/json")
            .body(Body::from(format!(
                r#"{{"error":"bad","you_sent":"{auth}"}}"#
            )))
            .unwrap(),
        Mode::Sse(chunks) => {
            let stream = futures_util::stream::iter(
                chunks
                    .into_iter()
                    .map(|c| Ok::<_, std::io::Error>(Bytes::from(c))),
            );
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Body::from_stream(stream))
                .unwrap()
        }
    }
}

fn header_list(headers: &HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
        .collect()
}

/// One HTTP/1.1 connection to a local server, for keep-alive requests.
pub struct Conn {
    sender: hyper::client::conn::http1::SendRequest<http_body_util::Full<Bytes>>,
}

#[derive(Debug)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Bytes,
}

impl Reply {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).expect("JSON body")
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

impl Conn {
    pub async fn open(addr: SocketAddr) -> std::io::Result<Self> {
        let stream = tokio::net::TcpStream::connect(addr).await?;
        let (sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(std::io::Error::other)?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        Ok(Self { sender })
    }

    pub async fn send(
        &mut self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: impl Into<Bytes>,
    ) -> Result<Reply, hyper::Error> {
        let mut builder = hyper::Request::builder()
            .method(method)
            .uri(path)
            .header("host", "127.0.0.1");
        for (k, v) in headers {
            builder = builder.header(*k, *v);
        }
        let request = builder
            .body(http_body_util::Full::new(body.into()))
            .unwrap();
        let response = self.sender.send_request(request).await?;
        let status = response.status().as_u16();
        let headers = header_list(response.headers());
        let body = response.into_body().collect().await?.to_bytes();
        Ok(Reply {
            status,
            headers,
            body,
        })
    }
}

/// Collects events in memory.
#[derive(Clone, Default)]
pub struct CaptureSink(pub Arc<Mutex<Vec<CoreEvent>>>);

impl EventSink for CaptureSink {
    fn emit(&self, event: CoreEvent) {
        self.0.lock().unwrap().push(event);
    }
}

impl CaptureSink {
    pub fn events(&self) -> Vec<CoreEvent> {
        self.0.lock().unwrap().clone()
    }
    pub fn error_codes(&self) -> Vec<String> {
        self.events()
            .into_iter()
            .filter_map(|e| match e {
                CoreEvent::Error { code, .. } => Some(code),
                _ => None,
            })
            .collect()
    }
}

/// Captures `tracing` output. One global subscriber (installed once per
/// test binary) writes into the active capture. A thread-local default
/// subscriber loses callsite interest when other tests register callsites
/// in parallel, which made captures miss lines. Logs of other tests that
/// run at the same time may land in the capture too, which only adds lines.
#[derive(Clone, Default)]
pub struct LogCapture(Arc<Mutex<Vec<u8>>>);

static ACTIVE_CAPTURE: Mutex<Option<LogCapture>> = Mutex::new(None);
static GLOBAL_SUBSCRIBER: std::sync::Once = std::sync::Once::new();

/// Removes the capture when dropped.
pub struct CaptureGuard;

impl Drop for CaptureGuard {
    fn drop(&mut self) {
        *ACTIVE_CAPTURE.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

struct GlobalWriter;

impl std::io::Write for GlobalWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Some(capture) = ACTIVE_CAPTURE
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
        {
            capture.0.lock().unwrap().extend_from_slice(buf);
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl LogCapture {
    pub fn install(&self) -> CaptureGuard {
        GLOBAL_SUBSCRIBER.call_once(|| {
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::INFO)
                .with_ansi(false)
                .with_writer(|| GlobalWriter)
                .finish();
            tracing::subscriber::set_global_default(subscriber)
                .expect("one global subscriber per test binary");
            tracing::callsite::rebuild_interest_cache();
        });
        *ACTIVE_CAPTURE.lock().unwrap_or_else(|p| p.into_inner()) = Some(self.clone());
        CaptureGuard
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

/// A pid that holds no socket of this process: one that cannot exist (odd,
/// so never a Windows pid, and above the Linux and macOS pid limits).
pub const NOT_A_PID: u32 = 2_000_000_001;
