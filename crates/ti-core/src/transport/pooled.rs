//! `PooledPlainKeyTransport`: HTTPS with the API key to the pooled Texas
//! Inference API (spec 6.3, B6). The only transport in phase 1.

use bytes::Bytes;
use futures_util::{StreamExt, TryStreamExt};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue, RETRY_AFTER};
use url::Url;

use super::{
    InferenceTransport, RateLimitMeta, TransportError, TransportKind, TransportStatus,
    UpstreamResponse,
};
use crate::BoxFuture;
use crate::clock;
use crate::egress::client::{EgressClient, EgressClientError};
use crate::keychain::{KeyCheckError, KeyValidator};
use crate::secret::SecretString;

/// Compiled-in base URL.
pub const BASE_URL: &str = "https://api.texasinference.ai/v1";
pub const STATUS_LABEL: &str = "Pooled API over HTTPS. Attestation runs in the gateway.";
/// Largest request body the transport sends.
pub const MAX_REQUEST_BODY: usize = 32 * 1024 * 1024;
/// Largest `/v1/models` answer the transport reads.
const MAX_MODELS_BODY: usize = 4 * 1024 * 1024;

pub fn user_agent() -> String {
    format!("TexasInference-Desktop/{}", env!("CARGO_PKG_VERSION"))
}

pub struct PooledPlainKeyTransport {
    client: EgressClient,
    base: String,
    auth: HeaderValue,
    key: SecretString,
}

impl PooledPlainKeyTransport {
    /// The production transport: compiled base URL, or `TI_TEST_UPSTREAM`
    /// when the `test-upstream` feature is on.
    pub fn new(key: &SecretString) -> Result<Self, TransportError> {
        #[cfg(feature = "test-upstream")]
        if let Ok(upstream) = std::env::var("TI_TEST_UPSTREAM") {
            let url = Url::parse(&upstream).map_err(|e| TransportError::Setup(e.to_string()))?;
            return Self::with_test_upstream(key, &url);
        }
        let client = EgressClient::new(&user_agent()).map_err(setup)?;
        Self::build(client, BASE_URL, key)
    }

    /// Points at a test upstream (plain HTTP on loopback allowed).
    #[cfg(any(test, feature = "test-upstream"))]
    pub fn with_test_upstream(key: &SecretString, base: &Url) -> Result<Self, TransportError> {
        let client = EgressClient::with_test_upstream(&user_agent(), base).map_err(setup)?;
        Self::build(client, base.as_str(), key)
    }

    fn build(client: EgressClient, base: &str, key: &SecretString) -> Result<Self, TransportError> {
        let value = zeroize::Zeroizing::new(format!("Bearer {}", key.expose()));
        let mut auth = HeaderValue::from_str(&value).map_err(|_| {
            TransportError::Setup("the API key holds characters a header cannot carry".into())
        })?;
        auth.set_sensitive(true);
        Ok(Self {
            client,
            base: base.trim_end_matches('/').to_string(),
            auth,
            key: key.clone(),
        })
    }

    fn url(&self, path: &str) -> Result<Url, TransportError> {
        Url::parse(&format!("{}{path}", self.base))
            .map_err(|e| TransportError::Setup(e.to_string()))
    }

    fn authorization(&self) -> HeaderValue {
        #[cfg(feature = "breaks")]
        if let Ok(Some(forwarded)) = crate::breaks::FORWARDED_AUTH.try_with(|h| h.clone()) {
            return forwarded;
        }
        self.auth.clone()
    }
}

fn setup(err: EgressClientError) -> TransportError {
    match err {
        EgressClientError::Refused(why) => TransportError::Refused(why),
        EgressClientError::Setup(why) => TransportError::Setup(why),
    }
}

fn unreachable(err: reqwest::Error) -> TransportError {
    // reqwest errors name the URL, never the headers.
    TransportError::Unreachable(err.without_url().to_string())
}

/// Maximum rate-limit cooldown duration accepted from upstream headers or
/// persisted state (24 hours), preventing unbounded sleep / clock-skew DoS.
pub const MAX_PAUSE_MS: u64 = 24 * 60 * 60 * 1000;

/// Parses `Retry-After`, `x-ratelimit-remaining-requests`,
/// `x-ratelimit-remaining-tokens`, and `x-ratelimit-reset-*` headers into
/// [`RateLimitMeta`].
pub fn parse_rate_limit_headers(headers: &HeaderMap, now_ms: u64) -> RateLimitMeta {
    let retry_after_ms = headers
        .get(RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| parse_retry_after_ms(raw, now_ms));

    let remaining_requests = headers
        .get("x-ratelimit-remaining-requests")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());

    let remaining_tokens = headers
        .get("x-ratelimit-remaining-tokens")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());

    let max_reset = now_ms.saturating_add(MAX_PAUSE_MS);
    let mut reset_at_ms: Option<u64> =
        retry_after_ms.map(|ms| now_ms.saturating_add(ms).min(max_reset));

    for (name, value) in headers {
        let key = name.as_str();
        if (key == "x-ratelimit-reset" || key.starts_with("x-ratelimit-reset-"))
            && let Ok(raw) = value.to_str()
            && let Some(ts) = parse_reset_header_ms(raw, now_ms)
        {
            let bounded = ts.min(max_reset);
            reset_at_ms = Some(reset_at_ms.map_or(bounded, |cur| cur.max(bounded)));
        }
    }

    RateLimitMeta {
        retry_after_ms,
        remaining_requests,
        remaining_tokens,
        reset_at_ms,
    }
}

fn parse_retry_after_ms(raw: &str, now_ms: u64) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(secs) = trimmed.parse::<u64>() {
        return Some(secs.saturating_mul(1000).min(MAX_PAUSE_MS));
    }
    if let Ok(secs_f) = trimmed.parse::<f64>() {
        if !secs_f.is_finite() || secs_f < 0.0 {
            return None;
        }
        let scaled = secs_f * 1000.0;
        if !scaled.is_finite() || scaled >= MAX_PAUSE_MS as f64 {
            return Some(MAX_PAUSE_MS);
        }
        return Some((scaled.ceil() as u64).min(MAX_PAUSE_MS));
    }
    if let Some(ts) = clock::parse_rfc3339(trimmed) {
        return Some(ts.saturating_sub(now_ms).min(MAX_PAUSE_MS));
    }
    None
}

fn parse_reset_header_ms(raw: &str, now_ms: u64) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let max_reset = now_ms.saturating_add(MAX_PAUSE_MS);
    if let Some(ts) = clock::parse_rfc3339(trimmed) {
        return Some(ts.min(max_reset));
    }
    if let Ok(num) = trimmed.parse::<u64>() {
        let ts = if num >= 1_000_000_000_000 {
            num
        } else if num >= 1_000_000_000 {
            num.saturating_mul(1000)
        } else {
            now_ms.saturating_add(num.saturating_mul(1000).min(MAX_PAUSE_MS))
        };
        return Some(ts.min(max_reset));
    }
    parse_duration_ms(trimmed).map(|delta| {
        now_ms
            .saturating_add(delta.min(MAX_PAUSE_MS))
            .min(max_reset)
    })
}

/// Parses Go/OpenAI-style duration strings such as `"500ms"`, `"2s"`, `"1m30s"`,
/// `"2h15m30s"`, or `"1.5s"` into milliseconds, clamped to [`MAX_PAUSE_MS`].
fn parse_duration_ms(input: &str) -> Option<u64> {
    let mut s = input.trim();
    if s.is_empty() {
        return None;
    }
    let mut total_ms: u64 = 0;
    let mut parsed_any = false;
    while !s.is_empty() {
        let num_end = s
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(s.len());
        if num_end == 0 {
            return None;
        }
        let value: f64 = s[..num_end].parse().ok()?;
        if !value.is_finite() || value < 0.0 {
            return None;
        }
        s = &s[num_end..];
        let unit_end = s
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .unwrap_or(s.len());
        let unit = &s[..unit_end];
        let mult_ms = match unit {
            "ms" => 1.0,
            "s" => 1_000.0,
            "m" => 60_000.0,
            "h" => 3_600_000.0,
            _ => return None,
        };
        let scaled = value * mult_ms;
        let add = if !scaled.is_finite() || scaled >= MAX_PAUSE_MS as f64 {
            MAX_PAUSE_MS
        } else {
            (scaled.ceil() as u64).min(MAX_PAUSE_MS)
        };
        total_ms = total_ms.saturating_add(add).min(MAX_PAUSE_MS);
        parsed_any = true;
        s = &s[unit_end..];
    }
    parsed_any.then_some(total_ms)
}

pub(super) async fn read_limited(
    response: reqwest::Response,
    limit: usize,
) -> Result<Bytes, TransportError> {
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| TransportError::Stream(e.without_url().to_string()))?;
        let room = limit.saturating_sub(body.len());
        body.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if body.len() >= limit {
            break;
        }
    }
    Ok(Bytes::from(body))
}

impl InferenceTransport for PooledPlainKeyTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::PooledPlainKey
    }

    fn status(&self) -> TransportStatus {
        TransportStatus {
            kind: TransportKind::PooledPlainKey,
            label: STATUS_LABEL.to_string(),
            verification: None,
        }
    }

    fn models(&self) -> BoxFuture<'_, Result<Bytes, TransportError>> {
        Box::pin(async move {
            let request = self
                .client
                .get(self.url("/models")?)
                .map_err(setup)?
                .header(AUTHORIZATION, self.authorization())
                .header(ACCEPT, "application/json");
            let response = request.send().await.map_err(unreachable)?;
            let status = response.status().as_u16();
            let body = read_limited(response, MAX_MODELS_BODY).await?;
            if (200..300).contains(&status) {
                Ok(body)
            } else {
                Err(TransportError::Upstream { status, body })
            }
        })
    }

    fn scrub_secrets(&self) -> Vec<SecretString> {
        vec![self.key.clone()]
    }

    fn chat(
        &self,
        body: Bytes,
        stream: bool,
    ) -> BoxFuture<'_, Result<UpstreamResponse, TransportError>> {
        Box::pin(async move {
            if body.len() > MAX_REQUEST_BODY {
                return Err(TransportError::BodyTooLarge {
                    limit: MAX_REQUEST_BODY,
                });
            }
            let accept = if stream {
                "text/event-stream"
            } else {
                "application/json"
            };
            let request = self
                .client
                .post(self.url("/chat/completions")?)
                .map_err(setup)?
                .header(AUTHORIZATION, self.authorization())
                .header(CONTENT_TYPE, "application/json")
                .header(ACCEPT, accept)
                .body(body);
            let response = request.send().await.map_err(unreachable)?;
            let status = response.status().as_u16();
            let content_type = response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            let rate_limit = parse_rate_limit_headers(response.headers(), clock::now_millis());
            let body = response
                .bytes_stream()
                .map_err(|e| TransportError::Stream(e.without_url().to_string()));
            Ok(UpstreamResponse {
                status,
                content_type,
                rate_limit,
                body: Box::pin(body),
            })
        })
    }
}

/// Validates a candidate key with `GET /v1/models` (spec 6.2).
pub struct ModelsKeyValidator {
    #[cfg(any(test, feature = "test-upstream"))]
    test_base: Option<Url>,
}

impl ModelsKeyValidator {
    pub fn new() -> Self {
        Self {
            #[cfg(any(test, feature = "test-upstream"))]
            test_base: None,
        }
    }

    #[cfg(any(test, feature = "test-upstream"))]
    pub fn with_test_upstream(base: Url) -> Self {
        Self {
            test_base: Some(base),
        }
    }

    fn transport(&self, key: &SecretString) -> Result<PooledPlainKeyTransport, TransportError> {
        #[cfg(any(test, feature = "test-upstream"))]
        if let Some(base) = &self.test_base {
            return PooledPlainKeyTransport::with_test_upstream(key, base);
        }
        PooledPlainKeyTransport::new(key)
    }
}

impl Default for ModelsKeyValidator {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyValidator for ModelsKeyValidator {
    fn validate<'a>(&'a self, key: &'a SecretString) -> BoxFuture<'a, Result<(), KeyCheckError>> {
        Box::pin(async move {
            let transport = self.transport(key).map_err(|_| KeyCheckError::Rejected)?;
            match transport.models().await {
                Ok(_) => Ok(()),
                Err(TransportError::Upstream {
                    status: 401 | 403, ..
                }) => Err(KeyCheckError::Rejected),
                Err(TransportError::Upstream { status, .. }) => Err(KeyCheckError::Unreachable(
                    format!("the API answered {status}"),
                )),
                Err(err) => Err(KeyCheckError::Unreachable(err.to_string())),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{MockUpstream, canary_key};

    #[test]
    fn pooled_constants_match_the_spec() {
        assert_eq!(BASE_URL, "https://api.texasinference.ai/v1");
        assert_eq!(
            STATUS_LABEL,
            "Pooled API over HTTPS. Attestation runs in the gateway."
        );
        assert_eq!(MAX_REQUEST_BODY, 32 * 1024 * 1024);
        assert_eq!(crate::egress::client::CONNECT_TIMEOUT.as_secs(), 10);
        assert_eq!(crate::egress::client::IDLE_READ_TIMEOUT.as_secs(), 120);
        assert!(user_agent().starts_with("TexasInference-Desktop/"));
        let key = canary_key();
        let transport = PooledPlainKeyTransport::new(&key).unwrap();
        assert_eq!(transport.kind(), TransportKind::PooledPlainKey);
        assert_eq!(transport.status().label, STATUS_LABEL);
        assert_eq!(transport.base, BASE_URL);
        assert!(transport.auth.is_sensitive());
    }

    #[tokio::test]
    async fn pooled_sends_bearer_and_user_agent() {
        let upstream = MockUpstream::start().await;
        let key = canary_key();
        let transport =
            PooledPlainKeyTransport::with_test_upstream(&key, &upstream.base()).unwrap();
        let body = Bytes::from_static(br#"{"model":"m","messages":[]}"#);
        let response = transport.chat(body.clone(), false).await.unwrap();
        assert_eq!(response.status, 200);
        let seen = upstream.last();
        assert_eq!(seen.method, "POST");
        assert_eq!(seen.path, "/v1/chat/completions");
        assert_eq!(
            seen.header("authorization").unwrap(),
            format!("Bearer {}", key.expose())
        );
        assert!(
            seen.header("user-agent")
                .unwrap()
                .starts_with("TexasInference-Desktop/")
        );
        assert_eq!(seen.header("content-type").unwrap(), "application/json");
        assert_eq!(seen.body, body);
        transport.models().await.unwrap();
        assert_eq!(upstream.last().path, "/v1/models");
    }

    #[tokio::test]
    async fn pooled_refuses_oversized_body() {
        let upstream = MockUpstream::start().await;
        let transport =
            PooledPlainKeyTransport::with_test_upstream(&canary_key(), &upstream.base()).unwrap();
        let body = Bytes::from(vec![b' '; MAX_REQUEST_BODY + 1]);
        let err = transport.chat(body, false).await.err().unwrap();
        assert!(matches!(err, TransportError::BodyTooLarge { .. }));
        assert_eq!(upstream.count(), 0);
    }

    #[tokio::test]
    async fn models_error_is_passed_up() {
        let upstream = MockUpstream::start().await;
        upstream.respond_with(500, "application/json", r#"{"error":"boom"}"#);
        let transport =
            PooledPlainKeyTransport::with_test_upstream(&canary_key(), &upstream.base()).unwrap();
        match transport.models().await {
            Err(TransportError::Upstream { status: 500, body }) => {
                assert_eq!(&body[..], br#"{"error":"boom"}"#)
            }
            Err(other) => panic!("unexpected error {other:?}"),
            Ok(_) => panic!("expected an upstream error"),
        }
    }

    #[tokio::test]
    async fn validate_key_maps_401_to_rejected() {
        let upstream = MockUpstream::start().await;
        let validator = ModelsKeyValidator::with_test_upstream(upstream.base());
        let key = canary_key();
        assert_eq!(validator.validate(&key).await, Ok(()));
        upstream.respond_with(401, "application/json", r#"{"error":"bad key"}"#);
        assert_eq!(validator.validate(&key).await, Err(KeyCheckError::Rejected));
        upstream.respond_with(503, "text/plain", "down");
        assert!(matches!(
            validator.validate(&key).await,
            Err(KeyCheckError::Unreachable(_))
        ));
    }

    #[test]
    fn production_client_refuses_plain_http_upstreams() {
        let client = EgressClient::new("test").unwrap();
        assert!(
            client
                .check(&Url::parse("http://127.0.0.1:1/v1/models").unwrap())
                .is_err()
        );
    }

    #[test]
    fn parse_rate_limit_headers_handles_retry_after_and_x_ratelimit_variants() {
        let now = 1_700_000_000_000u64;
        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, HeaderValue::from_static("2"));
        headers.insert(
            "x-ratelimit-remaining-requests",
            HeaderValue::from_static("0"),
        );
        headers.insert(
            "x-ratelimit-remaining-tokens",
            HeaderValue::from_static("42000"),
        );
        headers.insert("x-ratelimit-reset-requests", HeaderValue::from_static("5s"));
        headers.insert(
            "x-ratelimit-reset-tokens",
            HeaderValue::from_static("1m30s"),
        );

        let meta = parse_rate_limit_headers(&headers, now);
        assert_eq!(meta.retry_after_ms, Some(2_000));
        assert_eq!(meta.remaining_requests, Some(0));
        assert_eq!(meta.remaining_tokens, Some(42_000));
        // Max of Retry-After (2s), reset-requests (5s), reset-tokens (90s).
        assert_eq!(meta.reset_at_ms, Some(now + 90_000));
    }

    #[test]
    fn parse_rate_limit_headers_handles_epoch_rfc3339_and_malformed_values() {
        let now = clock::parse_rfc3339("2026-12-13T19:00:00Z").unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, HeaderValue::from_static("not-a-number"));
        headers.insert(
            "x-ratelimit-remaining-requests",
            HeaderValue::from_static("abc"),
        );
        headers.insert(
            "x-ratelimit-reset",
            HeaderValue::from_static("2026-12-13T20:00:00Z"),
        );
        let meta = parse_rate_limit_headers(&headers, now);
        assert_eq!(meta.retry_after_ms, None);
        assert_eq!(meta.remaining_requests, None);
        assert_eq!(
            meta.reset_at_ms,
            clock::parse_rfc3339("2026-12-13T20:00:00Z")
        );

        let now_epoch = 1_700_000_000_000u64;
        let mut epoch_headers = HeaderMap::new();
        epoch_headers.insert(
            "x-ratelimit-reset-requests",
            HeaderValue::from_static("1700000060"),
        );
        let epoch_meta = parse_rate_limit_headers(&epoch_headers, now_epoch);
        assert_eq!(epoch_meta.reset_at_ms, Some(1_700_000_060_000));

        let mut ms_headers = HeaderMap::new();
        ms_headers.insert(
            "x-ratelimit-reset-requests",
            HeaderValue::from_static("500ms"),
        );
        let ms_meta = parse_rate_limit_headers(&ms_headers, now_epoch);
        assert_eq!(ms_meta.reset_at_ms, Some(now_epoch + 500));
    }

    #[test]
    fn parse_rate_limit_headers_clamps_extreme_values_and_rejects_non_finite_floats() {
        let now = 1_700_000_000_000u64;
        for non_finite in ["NaN", "inf", "-inf", "-5.0"] {
            let mut h = HeaderMap::new();
            h.insert(RETRY_AFTER, HeaderValue::from_str(non_finite).unwrap());
            let meta = parse_rate_limit_headers(&h, now);
            assert_eq!(meta.retry_after_ms, None, "must reject {non_finite}");
            assert_eq!(meta.reset_at_ms, None, "must reject {non_finite}");
        }

        // 1e308 overflows `secs_f * 1000.0` to infinity; must clamp to MAX_PAUSE_MS.
        let mut huge_float = HeaderMap::new();
        huge_float.insert(RETRY_AFTER, HeaderValue::from_static("1e308"));
        let meta = parse_rate_limit_headers(&huge_float, now);
        assert_eq!(meta.retry_after_ms, Some(MAX_PAUSE_MS));
        assert_eq!(meta.reset_at_ms, Some(now + MAX_PAUSE_MS));

        // Huge u64 integer Retry-After and far-future reset timestamp must clamp to MAX_PAUSE_MS.
        let mut huge_int = HeaderMap::new();
        huge_int.insert(
            RETRY_AFTER,
            HeaderValue::from_static("18446744073709551615"),
        );
        huge_int.insert(
            "x-ratelimit-reset-requests",
            HeaderValue::from_static("9999999999999999999"),
        );
        let meta = parse_rate_limit_headers(&huge_int, now);
        assert_eq!(meta.retry_after_ms, Some(MAX_PAUSE_MS));
        assert_eq!(meta.reset_at_ms, Some(now + MAX_PAUSE_MS));
    }
}
