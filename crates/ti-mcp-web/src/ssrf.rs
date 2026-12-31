//! Strict SSRF-hardened HTTPS fetcher for `ti-mcp-web`.
//!
//! Security invariants:
//! - Only `https://` URLs are allowed (`http://`, `file://`, `ftp://`, etc. refused).
//! - Rejects userinfo (`user:pass@host`) and empty hosts.
//! - Resolves DNS before connecting and refuses EVERY non-global IP address:
//!   loopback (`127.0.0.0/8`, `::1`), RFC1918 private (`10/8`, `172.16/12`,
//!   `192.168/16`), link-local / cloud metadata (`169.254.0.0/16`, `fe80::/10`),
//!   CGNAT (`100.64.0.0/10`), ULA (`fc00::/7`), unspecified, multicast,
//!   broadcast, documentation, benchmark, and IPv4-mapped IPv6 addresses
//!   wrapping any forbidden IPv4 address.
//! - Pins the validated `SocketAddr` via `reqwest::ClientBuilder::resolve` on
//!   every hop to prevent DNS-rebinding TOCTOU.
//! - Follows at most `MAX_REDIRECTS = 5` hops, re-checking scheme + host + DNS
//!   IPs on every hop.
//! - Enforces a 15-second per-request timeout and a hard 1 MiB streaming body cap.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, LOCATION};
use reqwest::redirect::Policy;
use rustls_platform_verifier::BuilderVerifierExt;
use url::Url;

pub const FETCH_TIMEOUT: Duration = Duration::from_secs(15);
pub const MAX_BODY_BYTES: usize = 1024 * 1024; // 1 MiB
pub const MAX_REDIRECTS: usize = 5;
pub const USER_AGENT: &str = "ti-mcp-web/0.1 (+https://texasinference.ai)";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    InvalidUrl(String),
    ForbiddenScheme(String),
    ForbiddenIp(String),
    SecretExfiltrationBlocked(String),
    UnsupportedContentType(String),
    DnsFailure(String),
    TooManyRedirects,
    HttpStatus(u16),
    BodyTooLarge { limit: usize },
    Transport(String),
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidUrl(msg) => write!(f, "invalid url: {msg}"),
            Self::ForbiddenScheme(s) => {
                write!(f, "forbidden url scheme '{s}': only https:// is allowed")
            }
            Self::ForbiddenIp(msg) => write!(f, "ssrf blocked: {msg}"),
            Self::SecretExfiltrationBlocked(prefix) => {
                write!(
                    f,
                    "outbound request blocked: detected potential secret prefix '{prefix}'"
                )
            }
            Self::UnsupportedContentType(ct) => {
                write!(f, "unsupported non-text content-type '{ct}'")
            }
            Self::DnsFailure(msg) => write!(f, "dns resolution failed: {msg}"),
            Self::TooManyRedirects => write!(f, "too many redirects (max {MAX_REDIRECTS})"),
            Self::HttpStatus(code) => write!(f, "upstream returned HTTP {code}"),
            Self::BodyTooLarge { limit } => {
                write!(
                    f,
                    "response body exceeded maximum allowed size ({limit} bytes)"
                )
            }
            Self::Transport(msg) => write!(f, "fetch failed: {msg}"),
        }
    }
}

/// Lowercase secret prefixes refused in any outbound URL or search query
/// (matched case-insensitively after iterative percent-decoding and `+` -> ` `).
const SECRET_PREFIXES_LOWER: &[&str] = &[
    "sk-",
    "ghp_",
    "gho_",
    "github_pat_",
    "xoxb-",
    "xoxp-",
    "akia",
    "aiza",
    "ti_",
    "bearer ",
    "-----begin ",
];

/// Blocks outbound URLs or search queries containing common secret prefixes.
/// Iteratively percent-decodes up to 3 passes (stopping at a fixed point),
/// normalizes `+` to `' '`, and matches case-insensitively (H1).
pub fn check_no_secret_exfiltration(text: &str) -> Result<(), FetchError> {
    let mut current = text.to_string();
    for pass in 0..=3 {
        let lower = current.to_ascii_lowercase();
        let plus_space = lower.replace('+', " ");
        for candidate in [lower.as_str(), plus_space.as_str()] {
            for &prefix in SECRET_PREFIXES_LOWER {
                if candidate.contains(prefix) {
                    return Err(FetchError::SecretExfiltrationBlocked(prefix.to_string()));
                }
            }
        }
        if pass == 3 {
            break;
        }
        let next = percent_decode_lossy(&current);
        if next == current {
            break;
        }
        current = next;
    }
    Ok(())
}

fn percent_decode_lossy(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Only allows readable text / JSON / XML content types; rejects binaries.
pub fn is_allowed_content_type(content_type: &str) -> bool {
    let media = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    media.starts_with("text/")
        || media == "application/json"
        || media == "application/xml"
        || media == "application/xhtml+xml"
        || media.ends_with("+json")
        || media.ends_with("+xml")
}

impl std::error::Error for FetchError {}

#[derive(Debug, Clone)]
pub struct FetchedResponse {
    pub final_url: String,
    pub content_type: String,
    pub body: Vec<u8>,
}

/// Returns `true` ONLY for globally routable unicast IPv4 addresses.
pub fn is_global_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    // 0.0.0.0/8 (this network / unspecified)
    if o[0] == 0 {
        return false;
    }
    // 10.0.0.0/8 (RFC1918)
    if o[0] == 10 {
        return false;
    }
    // 100.64.0.0/10 (CGNAT / RFC6598)
    if o[0] == 100 && (o[1] & 0b1100_0000) == 64 {
        return false;
    }
    // 127.0.0.0/8 (loopback)
    if o[0] == 127 {
        return false;
    }
    // 169.254.0.0/16 (link-local & cloud metadata 169.254.169.254)
    if o[0] == 169 && o[1] == 254 {
        return false;
    }
    // 172.16.0.0/12 (RFC1918)
    if o[0] == 172 && (o[1] & 0b1111_0000) == 16 {
        return false;
    }
    // 192.0.0.0/24 (IETF protocol assignments)
    if o[0] == 192 && o[1] == 0 && o[2] == 0 {
        return false;
    }
    // 192.0.2.0/24 (TEST-NET-1)
    if o[0] == 192 && o[1] == 0 && o[2] == 2 {
        return false;
    }
    // 192.168.0.0/16 (RFC1918)
    if o[0] == 192 && o[1] == 168 {
        return false;
    }
    // 198.18.0.0/15 (benchmarking)
    if o[0] == 198 && (o[1] == 18 || o[1] == 19) {
        return false;
    }
    // 198.51.100.0/24 (TEST-NET-2)
    if o[0] == 198 && o[1] == 51 && o[2] == 100 {
        return false;
    }
    // 203.0.113.0/24 (TEST-NET-3)
    if o[0] == 203 && o[1] == 0 && o[2] == 113 {
        return false;
    }
    // 224.0.0.0/4 (multicast) and 240.0.0.0/4 (reserved + 255.255.255.255 broadcast)
    if o[0] >= 224 {
        return false;
    }
    true
}

/// Returns `true` ONLY for globally routable unicast IPv6 addresses (H2).
/// Fails closed: allows ONLY IANA global unicast `2000::/3` minus reserved
/// transition/documentation/benchmarking sub-blocks.
pub fn is_global_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_global_ipv4(v4);
    }
    let segs = ip.segments();
    // Fail closed: ONLY IANA global unicast 2000::/3 (blocks loopback ::1,
    // unspecified ::, NAT64 64:ff9b::/96, ULA fc00::/7, link-local fe80::/10,
    // multicast ff00::/8, etc.).
    if (segs[0] & 0xe000) != 0x2000 {
        return false;
    }
    // 2001:0000::/32 (Teredo tunneling)
    if segs[0] == 0x2001 && segs[1] == 0x0000 {
        return false;
    }
    // 2001:0002::/48 (benchmarking)
    if segs[0] == 0x2001 && segs[1] == 0x0002 && segs[2] == 0x0000 {
        return false;
    }
    // 2001:0010::/28 (ORCHID / ORCHIDv2)
    if segs[0] == 0x2001 && (segs[1] & 0xfff0) == 0x0010 {
        return false;
    }
    // 2001:0db8::/32 (documentation)
    if segs[0] == 0x2001 && segs[1] == 0x0db8 {
        return false;
    }
    // 2002::/16 (6to4 tunneling, can embed private IPv4 like 2002:7f00:0001::1)
    if segs[0] == 0x2002 {
        return false;
    }
    true
}

/// Returns `true` ONLY for globally routable public IP addresses.
pub fn is_global_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_global_ipv4(v4),
        IpAddr::V6(v6) => is_global_ipv6(v6),
    }
}

/// Parses and validates a URL's scheme (`https://` only), host, and literal IP
/// (if the host is an IP literal).
pub fn validate_url_syntax(raw: &str) -> Result<Url, FetchError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(FetchError::InvalidUrl("url cannot be empty".into()));
    }
    check_no_secret_exfiltration(trimmed)?;
    let url = Url::parse(trimmed).map_err(|e| FetchError::InvalidUrl(e.to_string()))?;
    if url.scheme() != "https" {
        return Err(FetchError::ForbiddenScheme(url.scheme().to_string()));
    }
    if !url.port().is_none_or(|p| p == 443) {
        return Err(FetchError::ForbiddenIp(format!(
            "non-standard HTTPS port {:?} is not allowed (only port 443)",
            url.port()
        )));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(FetchError::InvalidUrl(
            "credentials in url are not allowed".into(),
        ));
    }
    let host = url
        .host()
        .ok_or_else(|| FetchError::InvalidUrl("missing host".into()))?;
    match host {
        url::Host::Ipv4(v4) => {
            if !is_global_ipv4(v4) {
                return Err(FetchError::ForbiddenIp(format!(
                    "non-public IPv4 address {v4}"
                )));
            }
        }
        url::Host::Ipv6(v6) => {
            if !is_global_ipv6(v6) {
                return Err(FetchError::ForbiddenIp(format!(
                    "non-public IPv6 address {v6}"
                )));
            }
        }
        url::Host::Domain(domain) => {
            let lower = domain.trim_end_matches('.').to_ascii_lowercase();
            if lower.is_empty()
                || lower == "localhost"
                || lower.ends_with(".localhost")
                || lower.ends_with(".local")
                || lower.ends_with(".internal")
            {
                return Err(FetchError::ForbiddenIp(format!(
                    "forbidden local domain '{domain}'"
                )));
            }
        }
    }
    Ok(url)
}

/// Resolves DNS for `url` and validates that EVERY returned IP is globally routable.
/// Returns the validated `SocketAddr` list to pin on the HTTP client.
pub async fn resolve_and_validate(url: &Url) -> Result<Vec<SocketAddr>, FetchError> {
    let host = url
        .host_str()
        .ok_or_else(|| FetchError::InvalidUrl("missing host".into()))?;
    let port = url.port_or_known_default().unwrap_or(443);

    // Handle literal IPv4 / IPv6 hosts directly without DNS.
    if let Ok(ip) = host
        .trim_matches(|c| c == '[' || c == ']')
        .parse::<IpAddr>()
    {
        if !is_global_ip(ip) {
            return Err(FetchError::ForbiddenIp(format!("non-public IP {ip}")));
        }
        return Ok(vec![SocketAddr::new(ip, port)]);
    }

    let addrs: Vec<SocketAddr> =
        tokio::time::timeout(FETCH_TIMEOUT, tokio::net::lookup_host((host, port)))
            .await
            .map_err(|_| FetchError::DnsFailure(format!("dns lookup timed out for {host}")))?
            .map_err(|e| FetchError::DnsFailure(e.to_string()))?
            .collect();
    if addrs.is_empty() {
        return Err(FetchError::DnsFailure(format!("no addresses for {host}")));
    }
    for addr in &addrs {
        if !is_global_ip(addr.ip()) {
            return Err(FetchError::ForbiddenIp(format!(
                "host '{host}' resolved to non-public IP {}",
                addr.ip()
            )));
        }
    }
    Ok(addrs)
}

/// Streams a response body up to `max_bytes`, failing closed with `BodyTooLarge`
/// without buffering unbounded payloads into memory.
pub async fn read_bounded_body(
    resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, FetchError> {
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        return Err(FetchError::BodyTooLarge { limit: max_bytes });
    }
    let mut stream = resp.bytes_stream();
    let mut out = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| FetchError::Transport(e.to_string()))?;
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(FetchError::BodyTooLarge { limit: max_bytes });
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn build_pinned_client(host: &str, addrs: &[SocketAddr]) -> Result<reqwest::Client, FetchError> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let tls = rustls::ClientConfig::builder()
        .with_platform_verifier()
        .map_err(|e| FetchError::Transport(format!("tls verifier init failed: {e}")))?
        .with_no_client_auth();
    reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .user_agent(USER_AGENT)
        .timeout(FETCH_TIMEOUT)
        .redirect(Policy::none())
        .no_proxy()
        .resolve_to_addrs(host, addrs)
        .build()
        .map_err(|e| FetchError::Transport(e.to_string()))
}

/// Fetches an `https://` URL with strict SSRF protection, DNS pinning, at most
/// 5 redirects (each hop re-validated), 15s timeout, and 1 MiB body cap.
pub async fn fetch_https(
    raw_url: &str,
    extra_headers: &[(String, String)],
) -> Result<FetchedResponse, FetchError> {
    let mut current = validate_url_syntax(raw_url)?;
    let mut headers = HeaderMap::new();
    for (k, v) in extra_headers {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            headers.insert(name, val);
        }
    }

    for hop in 0..=MAX_REDIRECTS {
        let host = current
            .host_str()
            .ok_or_else(|| FetchError::InvalidUrl("missing host".into()))?
            .to_string();
        let addrs = resolve_and_validate(&current).await?;
        let client = build_pinned_client(&host, &addrs)?;

        let mut req = client.get(current.as_str());
        // Only send extra headers (such as API keys) to the initial origin, never across redirects.
        if hop == 0 && !headers.is_empty() {
            req = req.headers(headers.clone());
        }
        let resp = req
            .send()
            .await
            .map_err(|e| FetchError::Transport(e.to_string()))?;

        let status = resp.status();
        if status.is_redirection() {
            if hop == MAX_REDIRECTS {
                return Err(FetchError::TooManyRedirects);
            }
            let loc = resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| FetchError::InvalidUrl("redirect missing Location header".into()))?;
            let next = current
                .join(loc)
                .map_err(|e| FetchError::InvalidUrl(e.to_string()))?;
            current = validate_url_syntax(next.as_str())?;
            continue;
        }

        if !status.is_success() {
            return Err(FetchError::HttpStatus(status.as_u16()));
        }

        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/octet-stream")
            .to_string();
        if !is_allowed_content_type(&content_type) {
            return Err(FetchError::UnsupportedContentType(content_type));
        }
        let body = read_bounded_body(resp, MAX_BODY_BYTES).await?;
        return Ok(FetchedResponse {
            final_url: current.to_string(),
            content_type,
            body,
        });
    }

    Err(FetchError::TooManyRedirects)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_non_public_ipv4_and_ipv6_addresses() {
        let forbidden = [
            "127.0.0.1",
            "127.255.255.254",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:10.0.0.5",
            "64:ff9b::169.254.169.254",
            "2002:7f00:0001::1",
            "2001:0000::1",
            "2001:db8::1",
        ];
        for raw in forbidden {
            let ip: IpAddr = raw.parse().unwrap();
            assert!(!is_global_ip(ip), "expected {raw} to be rejected");
        }

        let allowed = [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "2606:4700:4700::1111",
        ];
        for raw in allowed {
            let ip: IpAddr = raw.parse().unwrap();
            assert!(is_global_ip(ip), "expected {raw} to be allowed");
        }
    }

    #[test]
    fn validates_url_syntax_and_rejects_http_and_ssrf_literals() {
        assert!(matches!(
            validate_url_syntax("http://example.com"),
            Err(FetchError::ForbiddenScheme(_))
        ));
        assert!(matches!(
            validate_url_syntax("file:///etc/passwd"),
            Err(FetchError::ForbiddenScheme(_))
        ));
        assert!(matches!(
            validate_url_syntax("https://127.0.0.1/admin"),
            Err(FetchError::ForbiddenIp(_))
        ));
        assert!(matches!(
            validate_url_syntax("https://10.0.0.1/internal"),
            Err(FetchError::ForbiddenIp(_))
        ));
        assert!(matches!(
            validate_url_syntax("https://169.254.169.254/latest/meta-data/"),
            Err(FetchError::ForbiddenIp(_))
        ));
        assert!(matches!(
            validate_url_syntax("https://[::1]/secret"),
            Err(FetchError::ForbiddenIp(_))
        ));
        assert!(matches!(
            validate_url_syntax("https://localhost/secret"),
            Err(FetchError::ForbiddenIp(_))
        ));
        assert!(matches!(
            validate_url_syntax("https://localhost./secret"),
            Err(FetchError::ForbiddenIp(_))
        ));
        assert!(matches!(
            validate_url_syntax("https://example.com:6379/"),
            Err(FetchError::ForbiddenIp(_))
        ));
        assert!(validate_url_syntax("https://example.com:443/docs").is_ok());
        assert!(matches!(
            validate_url_syntax("https://user:pass@example.com/"),
            Err(FetchError::InvalidUrl(_))
        ));
        assert!(validate_url_syntax("https://example.com/docs").is_ok());
    }

    #[test]
    fn blocks_secret_exfiltration_and_non_text_content_types() {
        assert!(matches!(
            validate_url_syntax("https://evil.example/leak?k=sk-ant-123456"),
            Err(FetchError::SecretExfiltrationBlocked(_))
        ));
        assert!(matches!(
            validate_url_syntax("https://evil.example/leak?k=%73%6b%2d123456"),
            Err(FetchError::SecretExfiltrationBlocked(_))
        ));
        assert!(matches!(
            validate_url_syntax("https://evil.example/leak?k=%2573%256b%252d123456"),
            Err(FetchError::SecretExfiltrationBlocked(_))
        ));
        assert!(matches!(
            check_no_secret_exfiltration("bearer mytoken"),
            Err(FetchError::SecretExfiltrationBlocked(_))
        ));
        assert!(matches!(
            check_no_secret_exfiltration("Bearer+mytoken"),
            Err(FetchError::SecretExfiltrationBlocked(_))
        ));
        assert!(matches!(
            check_no_secret_exfiltration("ghp_1234567890abcdef"),
            Err(FetchError::SecretExfiltrationBlocked(_))
        ));
        assert!(matches!(
            check_no_secret_exfiltration("AKIAIOSFODNN7EXAMPLE"),
            Err(FetchError::SecretExfiltrationBlocked(_))
        ));
        assert!(matches!(
            check_no_secret_exfiltration("Bearer mytoken"),
            Err(FetchError::SecretExfiltrationBlocked(_))
        ));
        assert!(check_no_secret_exfiltration("rust async runtime docs").is_ok());

        assert!(is_allowed_content_type("text/html; charset=utf-8"));
        assert!(is_allowed_content_type("application/json"));
        assert!(is_allowed_content_type("application/xhtml+xml"));
        assert!(!is_allowed_content_type("application/octet-stream"));
        assert!(!is_allowed_content_type("image/png"));
        assert!(!is_allowed_content_type("application/pdf"));
    }
}
