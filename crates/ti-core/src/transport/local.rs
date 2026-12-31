//! `LoopbackLocalTransport`: plain HTTP/HTTPS to a local loopback model server
//! (such as Ollama on `127.0.0.1` or `::1`), with zero Texas Inference API key
//! headers and strict SSRF refusal for any non-loopback host or IP (RFC-1 L1).
//!
//! Bypasses `PooledPlainKeyTransport` and `EgressClient::check` (which remain
//! HTTPS/443 `ALLOWED_HOSTS` only).

use bytes::Bytes;
use futures_util::TryStreamExt;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use url::Url;

use super::pooled::{MAX_REQUEST_BODY, parse_rate_limit_headers, read_limited, user_agent};
use super::{InferenceTransport, TransportError, TransportKind, TransportStatus, UpstreamResponse};
use crate::BoxFuture;
use crate::clock;
use crate::egress::client::{EgressClientError, LoopbackClient, check_loopback_url};
use crate::secret::SecretString;

pub const STATUS_LABEL: &str = "Local loopback model server (no API key).";
pub const STATUS_LABEL_WITH_KEY: &str = "Local loopback model server (with local API key).";
const MAX_MODELS_BODY: usize = 4 * 1024 * 1024;

fn map_client_err(err: EgressClientError) -> TransportError {
    match err {
        EgressClientError::Refused(why) => TransportError::Refused(why),
        EgressClientError::Setup(why) => TransportError::Setup(why),
    }
}

/// Enforces that `url` targets literal `127.0.0.1` or `::1` over HTTP/HTTPS
/// with no embedded credentials, query string, or fragment. Refuses
/// `localhost` (DNS rebinding), `0.0.0.0`, non-`127.0.0.1` loopback ranges,
/// IPv4-mapped IPv6 addresses, private LAN ranges, cloud metadata IPs, and all
/// external domains.
pub fn validate_loopback_url(url: &Url) -> Result<(), TransportError> {
    check_loopback_url(url).map_err(map_client_err)
}

/// Transport for local loopback model servers (e.g. Ollama or an SSH-tunneled
/// vLLM GPU server on `127.0.0.1` / `::1`). Never routes outside literal
/// `127.0.0.1` or `::1`. When constructed via [`Self::new`], attaches zero
/// `Authorization` headers; when constructed via [`Self::new_with_key`] with
/// an explicit user-supplied local key, attaches `Authorization: Bearer <key>`
/// only to that loopback endpoint and includes the key in [`Self::scrub_secrets`].
pub struct LoopbackLocalTransport {
    client: LoopbackClient,
    base: String,
    api_key: Option<SecretString>,
    auth_header: Option<HeaderValue>,
}

impl LoopbackLocalTransport {
    pub fn new(base: &Url) -> Result<Self, TransportError> {
        Self::new_with_key(base, None)
    }

    pub fn new_with_key(base: &Url, api_key: Option<SecretString>) -> Result<Self, TransportError> {
        validate_loopback_url(base)?;
        let client = LoopbackClient::new(&user_agent()).map_err(map_client_err)?;
        let (api_key, auth_header) = match api_key {
            Some(key) if !key.expose().trim().is_empty() => {
                let trimmed = key.expose().trim().to_string();
                let header = HeaderValue::from_str(&format!("Bearer {trimmed}")).map_err(|_| {
                    TransportError::Setup(
                        "local API key contains invalid HTTP header characters".into(),
                    )
                })?;
                (Some(SecretString::new(trimmed)), Some(header))
            }
            _ => (None, None),
        };
        Ok(Self {
            client,
            base: base.as_str().trim_end_matches('/').to_string(),
            api_key,
            auth_header,
        })
    }

    fn url(&self, path: &str) -> Result<Url, TransportError> {
        let parsed = Url::parse(&format!("{}{path}", self.base))
            .map_err(|e| TransportError::Setup(e.to_string()))?;
        validate_loopback_url(&parsed)?;
        Ok(parsed)
    }
}

fn unreachable(err: reqwest::Error) -> TransportError {
    TransportError::Unreachable(err.without_url().to_string())
}

impl InferenceTransport for LoopbackLocalTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::LoopbackLocal
    }

    fn status(&self) -> TransportStatus {
        TransportStatus {
            kind: TransportKind::LoopbackLocal,
            label: if self.api_key.is_some() {
                STATUS_LABEL_WITH_KEY.to_string()
            } else {
                STATUS_LABEL.to_string()
            },
            verification: None,
        }
    }

    fn scrub_secrets(&self) -> Vec<SecretString> {
        self.api_key.clone().into_iter().collect()
    }

    fn models(&self) -> BoxFuture<'_, Result<Bytes, TransportError>> {
        Box::pin(async move {
            let url = self.url("/models")?;
            let mut req = self
                .client
                .get(url)
                .map_err(map_client_err)?
                .header(ACCEPT, "application/json");
            if let Some(auth) = &self.auth_header {
                req = req.header(AUTHORIZATION, auth.clone());
            }
            let response = req.send().await.map_err(unreachable)?;
            let status = response.status().as_u16();
            let body = read_limited(response, MAX_MODELS_BODY).await?;
            if (200..300).contains(&status) {
                Ok(body)
            } else {
                Err(TransportError::Upstream { status, body })
            }
        })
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
            let url = self.url("/chat/completions")?;
            let mut req = self
                .client
                .post(url)
                .map_err(map_client_err)?
                .header(CONTENT_TYPE, "application/json")
                .header(ACCEPT, accept);
            if let Some(auth) = &self.auth_header {
                req = req.header(AUTHORIZATION, auth.clone());
            }
            let response = req.body(body).send().await.map_err(unreachable)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::MockUpstream;

    #[test]
    fn accepts_only_literal_ipv4_and_ipv6_loopback() {
        for good in [
            "http://127.0.0.1:11434/v1",
            "https://127.0.0.1:11434/v1",
            "http://[::1]:11434/v1",
            "https://[::1]:11434/v1",
        ] {
            let url = Url::parse(good).unwrap();
            assert!(
                LoopbackLocalTransport::new(&url).is_ok(),
                "expected loopback URL to be accepted: {good}"
            );
        }
    }

    #[test]
    fn refuses_non_loopback_hosts_and_ssrf_targets() {
        for bad in [
            "http://localhost:11434/v1",
            "http://0.0.0.0:11434/v1",
            "http://127.0.0.2:11434/v1",
            "http://169.254.169.254/latest/meta-data",
            "http://10.0.0.1:11434/v1",
            "http://192.168.1.10:11434/v1",
            "http://[::ffff:127.0.0.1]:11434/v1",
            "http://[::ffff:169.254.169.254]:80/v1",
            "https://api.texasinference.ai/v1",
            "https://example.com/v1",
            "http://user:pass@127.0.0.1:11434/v1",
            "http://127.0.0.1:11434/v1?key=secret",
            "http://127.0.0.1:11434/v1#frag",
            "file:///etc/passwd",
            "ftp://127.0.0.1:21/v1",
        ] {
            let url = Url::parse(bad).unwrap();
            let err = LoopbackLocalTransport::new(&url).err();
            assert!(
                matches!(err, Some(TransportError::Refused(_))),
                "expected TransportError::Refused for {bad}, got {err:?}"
            );
        }
    }

    #[tokio::test]
    async fn loopback_transport_sends_zero_api_key_headers() {
        let upstream = MockUpstream::start().await;
        let transport = LoopbackLocalTransport::new(&upstream.base()).unwrap();
        assert_eq!(transport.kind(), TransportKind::LoopbackLocal);
        assert!(transport.scrub_secrets().is_empty());

        let body = Bytes::from_static(br#"{"model":"qwen2.5-coder","messages":[]}"#);
        let response = transport.chat(body.clone(), false).await.unwrap();
        assert_eq!(response.status, 200);
        let seen = upstream.last();
        assert_eq!(seen.method, "POST");
        assert_eq!(seen.path, "/v1/chat/completions");
        assert!(
            seen.header("authorization").is_none(),
            "LoopbackLocalTransport must never send an Authorization header"
        );
        assert_eq!(seen.body, body);

        transport.models().await.unwrap();
        let models_seen = upstream.last();
        assert_eq!(models_seen.path, "/v1/models");
        assert!(
            models_seen.header("authorization").is_none(),
            "LoopbackLocalTransport /models must never send an Authorization header"
        );
    }

    #[tokio::test]
    async fn loopback_transport_with_key_attaches_bearer_and_scrubs_secret() {
        let upstream = MockUpstream::start().await;
        let transport = LoopbackLocalTransport::new_with_key(
            &upstream.base(),
            Some(SecretString::new("glm-api-key-123")),
        )
        .unwrap();
        assert_eq!(transport.kind(), TransportKind::LoopbackLocal);
        assert_eq!(transport.scrub_secrets().len(), 1);
        assert_eq!(transport.scrub_secrets()[0].expose(), "glm-api-key-123");

        transport.models().await.unwrap();
        let models_seen = upstream.last();
        assert_eq!(
            models_seen.header("authorization"),
            Some("Bearer glm-api-key-123")
        );

        let body =
            Bytes::from_static(br#"{"model":"texas-foundry/glm-5.3-uncensored","messages":[]}"#);
        let response = transport.chat(body, false).await.unwrap();
        assert_eq!(response.status, 200);
        let chat_seen = upstream.last();
        assert_eq!(
            chat_seen.header("authorization"),
            Some("Bearer glm-api-key-123")
        );

        // Non-loopback host is still strictly refused even with a key.
        let remote = Url::parse("https://example.com/v1").unwrap();
        assert!(matches!(
            LoopbackLocalTransport::new_with_key(&remote, Some(SecretString::new("secret"))),
            Err(TransportError::Refused(_))
        ));
    }
}
