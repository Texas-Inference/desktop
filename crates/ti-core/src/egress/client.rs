//! `EgressClient`: the only `reqwest` client builder in the core (spec 6.5).
//! It refuses any host outside `api.texasinference.ai` and the updater
//! hosts, follows no redirects, and ignores proxy variables in the
//! environment, so no setting or answer can send the API key elsewhere.

use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;

use url::{Host, Url};

/// The Texas Inference API host.
pub const API_HOST: &str = "api.texasinference.ai";

/// The Texas Inference Cloud Console host (OAuth token exchange).
pub const CONSOLE_HOST: &str = "console.texasinference.ai";

/// Every host the core itself may reach.
pub const ALLOWED_HOSTS: [&str; 4] = [
    API_HOST,
    CONSOLE_HOST,
    "github.com",
    "objects.githubusercontent.com",
];

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest gap between two reads of a response, streams included.
pub const IDLE_READ_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum EgressClientError {
    #[error("{0}")]
    Refused(String),
    #[error("could not build the HTTPS client: {0}")]
    Setup(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TestUpstream {
    scheme: String,
    host: String,
    port: Option<u16>,
}

#[derive(Clone)]
pub struct EgressClient {
    client: reqwest::Client,
    test_upstream: Option<Arc<TestUpstream>>,
}

impl EgressClient {
    pub fn new(user_agent: &str) -> Result<Self, EgressClientError> {
        Ok(Self {
            client: build(user_agent, true)?,
            test_upstream: None,
        })
    }

    /// Also allows the one test upstream (plain HTTP on loopback). Test
    /// builds and the `test-upstream` feature only.
    #[cfg(any(test, feature = "test-upstream"))]
    pub fn with_test_upstream(user_agent: &str, upstream: &Url) -> Result<Self, EgressClientError> {
        let host = upstream
            .host_str()
            .ok_or_else(|| EgressClientError::Setup("test upstream has no host".into()))?;
        Ok(Self {
            client: build(user_agent, false)?,
            test_upstream: Some(Arc::new(TestUpstream {
                scheme: upstream.scheme().to_string(),
                host: host.to_string(),
                port: upstream.port_or_known_default(),
            })),
        })
    }

    /// Refuses every URL that is not HTTPS to an allowed host on 443 with
    /// no credentials in it.
    pub fn check(&self, url: &Url) -> Result<(), EgressClientError> {
        if ti_break!("egress-client-allowlist") {
            return Ok(());
        }
        let refused = |why: &str| {
            Err(EgressClientError::Refused(format!(
                "refused {why}: {}",
                redact(url)
            )))
        };
        if !url.username().is_empty() || url.password().is_some() {
            return refused("a URL with credentials");
        }
        let host = url.host_str().unwrap_or_default();
        if let Some(test) = &self.test_upstream
            && url.scheme() == test.scheme
            && host == test.host
            && url.port_or_known_default() == test.port
        {
            return Ok(());
        }
        if url.scheme() != "https" {
            return refused("a non-HTTPS URL");
        }
        if url.port_or_known_default() != Some(443) {
            return refused("a port other than 443");
        }
        if !ALLOWED_HOSTS.contains(&host) {
            return refused("a host outside the allowlist");
        }
        Ok(())
    }

    pub fn get(&self, url: Url) -> Result<reqwest::RequestBuilder, EgressClientError> {
        self.check(&url)?;
        Ok(self.client.get(url))
    }

    pub fn post(&self, url: Url) -> Result<reqwest::RequestBuilder, EgressClientError> {
        self.check(&url)?;
        Ok(self.client.post(url))
    }
}

fn redact(url: &Url) -> String {
    format!("{}://{}", url.scheme(), url.host_str().unwrap_or(""))
}

/// Enforces that `url` targets literal `127.0.0.1` or `::1` over HTTP/HTTPS
/// with no embedded credentials, query string, or fragment.
pub(crate) fn check_loopback_url(url: &Url) -> Result<(), EgressClientError> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(EgressClientError::Refused(format!(
            "loopback transport refused unsupported scheme: {}",
            url.scheme()
        )));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(EgressClientError::Refused(
            "loopback transport refused URL with embedded credentials".into(),
        ));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(EgressClientError::Refused(
            "loopback transport refused URL with query or fragment".into(),
        ));
    }
    match url.host() {
        Some(Host::Ipv4(ip)) if ip == Ipv4Addr::LOCALHOST => Ok(()),
        Some(Host::Ipv6(ip)) if ip == Ipv6Addr::LOCALHOST => Ok(()),
        _ => Err(EgressClientError::Refused(format!(
            "loopback transport only permits 127.0.0.1 or ::1 (refused host: {})",
            url.host_str().unwrap_or("<none>")
        ))),
    }
}

/// Loopback-only HTTP client wrapper for `LoopbackLocalTransport`. Keeps the
/// underlying `reqwest::Client` private to `egress/client.rs` and enforces
/// [`check_loopback_url`] on every request.
#[derive(Clone)]
pub(crate) struct LoopbackClient {
    client: reqwest::Client,
}

impl LoopbackClient {
    pub(crate) fn new(user_agent: &str) -> Result<Self, EgressClientError> {
        Ok(Self {
            client: build(user_agent, false)?,
        })
    }

    pub(crate) fn get(&self, url: Url) -> Result<reqwest::RequestBuilder, EgressClientError> {
        check_loopback_url(&url)?;
        Ok(self.client.get(url))
    }

    pub(crate) fn get_with_query(
        &self,
        mut url: Url,
        query: &[(&str, &str)],
    ) -> Result<reqwest::RequestBuilder, EgressClientError> {
        check_loopback_url(&url)?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        Ok(self.client.get(url))
    }

    pub(crate) fn post(&self, url: Url) -> Result<reqwest::RequestBuilder, EgressClientError> {
        check_loopback_url(&url)?;
        Ok(self.client.post(url))
    }
}

fn build(user_agent: &str, https_only: bool) -> Result<reqwest::Client, EgressClientError> {
    let setup = |e: &dyn std::fmt::Display| EgressClientError::Setup(e.to_string());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier =
        rustls_platform_verifier::Verifier::new(provider.clone()).map_err(|e| setup(&e))?;
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| setup(&e))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .https_only(https_only)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(IDLE_READ_TIMEOUT)
        .user_agent(user_agent)
        .build()
        .map_err(|e| setup(&e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_hosts_outside_the_allowlist() {
        let client = EgressClient::new("test").unwrap();
        for good in [
            "https://api.texasinference.ai/v1/models",
            "https://console.texasinference.ai/oauth/token",
            "https://github.com/Texas-Inference/desktop-releases",
            "https://objects.githubusercontent.com/x",
            "https://API.TexasInference.ai:443/v1",
        ] {
            assert!(client.check(&Url::parse(good).unwrap()).is_ok(), "{good}");
        }
        for bad in [
            "https://example.com/",
            "https://api.texasinference.ai.evil.com/",
            "https://evil.com/api.texasinference.ai",
            "http://api.texasinference.ai/v1",
            "https://api.texasinference.ai:8443/v1",
            "https://user:pw@api.texasinference.ai/v1",
            "https://api.texasinference.ai./v1",
            "https://127.0.0.1/",
            "https://[::1]/",
            "https://api.github.com/",
        ] {
            assert!(client.check(&Url::parse(bad).unwrap()).is_err(), "{bad}");
            assert!(client.get(Url::parse(bad).unwrap()).is_err(), "{bad}");
        }
    }

    #[test]
    fn test_upstream_allows_only_that_origin() {
        let upstream = Url::parse("http://127.0.0.1:4100/v1").unwrap();
        let client = EgressClient::with_test_upstream("test", &upstream).unwrap();
        assert!(
            client
                .check(&Url::parse("http://127.0.0.1:4100/v1/models").unwrap())
                .is_ok()
        );
        assert!(
            client
                .check(&Url::parse("http://127.0.0.1:4101/v1/models").unwrap())
                .is_err()
        );
        assert!(
            client
                .check(&Url::parse("http://example.com/").unwrap())
                .is_err()
        );
    }

    /// Spec 6.5: `EgressClient` is the only `reqwest` client builder.
    #[test]
    fn only_client_builder_in_the_core() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders = Vec::new();
        let mut stack = vec![src];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().is_none_or(|e| e != "rs") || path.ends_with("egress/client.rs")
                {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                for needle in [
                    "Client::builder",
                    "ClientBuilder",
                    "Client::new()",
                    "reqwest::get(",
                ] {
                    if text.contains(needle) {
                        offenders.push(format!("{}: {needle}", path.display()));
                    }
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "reqwest clients outside EgressClient: {offenders:?}"
        );
    }
}
