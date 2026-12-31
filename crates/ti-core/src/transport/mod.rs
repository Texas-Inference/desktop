//! Inference transport (spec 6.3). The model proxy depends only on
//! `InferenceTransport`, so a sealed transport (HPKE with worker
//! verification, the Sealed Transport card) replaces the pooled one with no
//! proxy, harness, or UI change.

pub mod draft;
pub mod local;
pub mod pooled;

use std::pin::Pin;

use bytes::Bytes;
use futures_util::Stream;
use serde::{Deserialize, Serialize};

pub use local::LoopbackLocalTransport;
pub use pooled::PooledPlainKeyTransport;

use crate::BoxFuture;
use crate::secret::SecretString;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportKind {
    PooledPlainKey,
    Sealed,
    LoopbackLocal,
}

/// Summary of a verified worker, filled only by a sealed transport.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VerificationSummary {
    pub worker_id: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TransportStatus {
    pub kind: TransportKind,
    pub label: String,
    pub verification: Option<VerificationSummary>,
}

pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, TransportError>> + Send>>;

/// Rate-limit metadata parsed from upstream response headers (RFC-1 L1).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateLimitMeta {
    pub retry_after_ms: Option<u64>,
    pub remaining_requests: Option<u64>,
    pub remaining_tokens: Option<u64>,
    pub reset_at_ms: Option<u64>,
}

/// An upstream answer: status, the `content-type` header, rate-limit metadata,
/// and the body as a byte stream.
pub struct UpstreamResponse {
    pub status: u16,
    pub content_type: Option<String>,
    pub rate_limit: RateLimitMeta,
    pub body: ByteStream,
}

#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("request body is larger than {limit} bytes")]
    BodyTooLarge { limit: usize },
    #[error("upstream answered {status}")]
    Upstream { status: u16, body: Bytes },
    #[error("refused by the egress client: {0}")]
    Refused(String),
    #[error("could not reach the upstream: {0}")]
    Unreachable(String),
    #[error("the upstream stream failed: {0}")]
    Stream(String),
    #[error("transport setup failed: {0}")]
    Setup(String),
}

pub trait InferenceTransport: Send + Sync {
    fn kind(&self) -> TransportKind;
    fn status(&self) -> TransportStatus;
    /// `GET /v1/models`. A non-2xx answer is `TransportError::Upstream`.
    fn models(&self) -> BoxFuture<'_, Result<Bytes, TransportError>>;
    /// `POST /v1/chat/completions` with the body as opaque bytes. Any
    /// status is returned as an `UpstreamResponse`.
    fn chat(
        &self,
        body: Bytes,
        stream: bool,
    ) -> BoxFuture<'_, Result<UpstreamResponse, TransportError>>;
    /// Secrets this transport sends upstream (the API key for the pooled
    /// transport). The model proxy scrubs every form of them from upstream
    /// error bodies, so the scrubber always follows the transport's current
    /// key. A transport that holds a credential must return it.
    fn scrub_secrets(&self) -> Vec<SecretString> {
        Vec::new()
    }
}

/// A transport with no upstream: every call is refused. Smoke mode uses it,
/// since a smoke launch has no API key and makes no upstream call (spec 13.3).
pub struct NoUpstream;

impl InferenceTransport for NoUpstream {
    fn kind(&self) -> TransportKind {
        TransportKind::PooledPlainKey
    }

    fn status(&self) -> TransportStatus {
        TransportStatus {
            kind: TransportKind::PooledPlainKey,
            label: "No upstream (smoke mode).".to_string(),
            verification: None,
        }
    }

    fn models(&self) -> BoxFuture<'_, Result<Bytes, TransportError>> {
        Box::pin(async { Err(TransportError::Refused("no upstream in this mode".into())) })
    }

    fn chat(
        &self,
        _body: Bytes,
        _stream: bool,
    ) -> BoxFuture<'_, Result<UpstreamResponse, TransportError>> {
        Box::pin(async { Err(TransportError::Refused("no upstream in this mode".into())) })
    }
}
