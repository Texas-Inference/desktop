//! Live security attestation verification for the configured inference endpoint.
//!
//! Checks the four confidential-compute invariants truthfully:
//! 1. No plaintext leaves device (bound strictly to local `TransportKind::Sealed`,
//!    never to a server-returned JSON boolean)
//! 2. NVIDIA attestation (GPU Confidential Computing / Blackwell CC quote)
//! 3. TDX attestation (Intel TDX Quote v4 hardware check)
//! 4. Worker attestation (admitted worker / signed model manifest binding)
//!
//! Every live probe sends a fresh 32-byte CSPRNG challenge nonce in both the
//! `X-TI-Attestation-Nonce` header and the `nonce` query parameter. Loopback
//! cleartext HTTP can never return `AttestationOverall::Verified`, and
//! self-asserted JSON `{"verified": true}` flags for remote hardware checks are
//! never trusted as `Verified` without local cryptographic quote verification.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

use crate::egress::client::{EgressClient, LoopbackClient};
use crate::transport::TransportKind;
use crate::transport::pooled::BASE_URL as CLOUD_API_BASE_URL;

const USER_AGENT: &str = concat!("texas-inference-desktop/", env!("CARGO_PKG_VERSION"));
const CLOUD_TIMEOUT: Duration = Duration::from_secs(5);
const LOOPBACK_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_BODY_BYTES: usize = 64 * 1024;
const NONCE_BYTES: usize = 32;

pub const NONCE_HEADER: &str = "X-TI-Attestation-Nonce";

pub const STEP_NO_PLAINTEXT: &str = "no_plaintext_leaves_device";
pub const STEP_NVIDIA: &str = "nvidia_attestation";
pub const STEP_TDX: &str = "tdx_attestation";
pub const STEP_WORKER: &str = "worker_attestation";

pub const DETAIL_POOLED_NO_PLAINTEXT: &str =
    "Plaintext JSON over HTTPS. Client-side encrypted transport is not active.";
pub const DETAIL_LOOPBACK_NO_PLAINTEXT: &str =
    "Cleartext HTTP loopback. Client-side encrypted transport is not active.";
pub const DETAIL_SEALED_NO_PLAINTEXT: &str = "Client-side sealed transport (HPKE) is active.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttestationStatus {
    Verified,
    Unverified,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttestationOverall {
    Verified,
    Unverified,
    LocalDev,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttestationStep {
    pub id: String,
    pub label: String,
    pub status: AttestationStatus,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttestationReport {
    pub overall: AttestationOverall,
    pub endpoint: String,
    pub checked_at: String,
    pub summary: String,
    pub steps: Vec<AttestationStep>,
}

struct RemoteStepSpec {
    id: &'static str,
    label: &'static str,
    self_asserted_unverified: &'static str,
    unverified_local: &'static str,
    unverified_cloud: &'static str,
    failed_default: &'static str,
}

const REMOTE_STEP_SPECS: [RemoteStepSpec; 3] = [
    RemoteStepSpec {
        id: STEP_NVIDIA,
        label: "NVIDIA attestation",
        self_asserted_unverified: "Endpoint self-reported NVIDIA attestation, but local cryptographic CC GPU quote verification (ti-verify) is not yet enabled.",
        unverified_local: "Local dev endpoint has no NVIDIA CC GPU quote.",
        unverified_cloud: "Endpoint did not return a verified NVIDIA CC GPU quote.",
        failed_default: "NVIDIA GPU attestation check failed.",
    },
    RemoteStepSpec {
        id: STEP_TDX,
        label: "TDX attestation",
        self_asserted_unverified: "Endpoint self-reported TDX attestation, but local cryptographic Intel TDX Quote v4 verification (ti-verify) is not yet enabled.",
        unverified_local: "Local dev endpoint has no Intel TDX Quote v4.",
        unverified_cloud: "Endpoint did not return a verified Intel TDX Quote v4.",
        failed_default: "Intel TDX hardware attestation check failed.",
    },
    RemoteStepSpec {
        id: STEP_WORKER,
        label: "Worker attestation",
        self_asserted_unverified: "Endpoint self-reported worker attestation, but local Ed25519 manifest signature verification (ti-verify) is not yet enabled.",
        unverified_local: "Local dev endpoint has no admitted worker manifest.",
        unverified_cloud: "Endpoint did not confirm an admitted worker manifest.",
        failed_default: "Worker manifest attestation check failed.",
    },
];

const TOTAL_STEPS: usize = 1 + REMOTE_STEP_SPECS.len();

fn now_iso8601() -> String {
    crate::clock::now_rfc3339()
}

fn generate_challenge_nonce() -> Result<String, String> {
    let mut bytes = [0u8; NONCE_BYTES];
    getrandom::fill(&mut bytes).map_err(|e| format!("CSPRNG nonce generation failed: {e}"))?;
    let mut hex = String::with_capacity(NONCE_BYTES * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

/// Step 1 (`no_plaintext_leaves_device`) is strictly bound to local client
/// transport state and never reads server-returned JSON booleans.
pub fn step_no_plaintext(transport_kind: TransportKind) -> AttestationStep {
    let (status, detail) = match transport_kind {
        TransportKind::Sealed => (AttestationStatus::Verified, DETAIL_SEALED_NO_PLAINTEXT),
        TransportKind::PooledPlainKey => {
            (AttestationStatus::Unverified, DETAIL_POOLED_NO_PLAINTEXT)
        }
        TransportKind::LoopbackLocal => {
            (AttestationStatus::Unverified, DETAIL_LOOPBACK_NO_PLAINTEXT)
        }
    };
    AttestationStep {
        id: STEP_NO_PLAINTEXT.to_string(),
        label: "No plaintext leaves device".to_string(),
        status,
        detail: detail.to_string(),
    }
}

fn build_uniform_steps(
    remote_status: AttestationStatus,
    is_local: bool,
    transport_kind: TransportKind,
) -> Vec<AttestationStep> {
    let mut steps = Vec::with_capacity(TOTAL_STEPS);
    steps.push(step_no_plaintext(transport_kind));
    for spec in &REMOTE_STEP_SPECS {
        let detail = match remote_status {
            AttestationStatus::Verified => spec.self_asserted_unverified,
            AttestationStatus::Unverified => {
                if is_local {
                    spec.unverified_local
                } else {
                    spec.unverified_cloud
                }
            }
            AttestationStatus::Failed => spec.failed_default,
        };
        let status = match remote_status {
            AttestationStatus::Verified => AttestationStatus::Unverified,
            other => other,
        };
        steps.push(AttestationStep {
            id: spec.id.to_string(),
            label: spec.label.to_string(),
            status,
            detail: detail.to_string(),
        });
    }
    steps
}

fn build_nonce_mismatch_steps(transport_kind: TransportKind) -> Vec<AttestationStep> {
    let mut steps = Vec::with_capacity(TOTAL_STEPS);
    steps.push(step_no_plaintext(transport_kind));
    for spec in &REMOTE_STEP_SPECS {
        steps.push(AttestationStep {
            id: spec.id.to_string(),
            label: spec.label.to_string(),
            status: AttestationStatus::Failed,
            detail: "Attestation response nonce did not match the fresh challenge nonce."
                .to_string(),
        });
    }
    steps
}

fn attestation_url_for(base: &str) -> Result<Url, String> {
    let trimmed = base.trim().trim_end_matches('/');
    let target = if trimmed.ends_with("/v1") {
        format!("{trimmed}/attestation")
    } else {
        format!("{trimmed}/v1/attestation")
    };
    Url::parse(&target).map_err(|e| format!("Invalid attestation URL: {e}"))
}

/// Parses remote hardware/worker attestation step status without ever trusting
/// self-asserted JSON booleans (`true` / `{"verified": true}`) as `Verified`.
fn parse_remote_step(
    payload: &Value,
    spec: &RemoteStepSpec,
    is_local: bool,
    top_level_denied: bool,
) -> AttestationStep {
    let checks = payload.get("checks").unwrap_or(payload);
    let entry = checks.get(spec.id);

    let (status, detail) = match entry {
        Some(Value::Bool(true)) => {
            if top_level_denied {
                (
                    AttestationStatus::Unverified,
                    if is_local {
                        spec.unverified_local.to_string()
                    } else {
                        spec.unverified_cloud.to_string()
                    },
                )
            } else {
                (
                    AttestationStatus::Unverified,
                    spec.self_asserted_unverified.to_string(),
                )
            }
        }
        Some(Value::Bool(false)) => (
            AttestationStatus::Unverified,
            if is_local {
                spec.unverified_local.to_string()
            } else {
                spec.unverified_cloud.to_string()
            },
        ),
        Some(Value::Object(map)) => {
            let explicit_verified = map.get("verified").and_then(Value::as_bool);
            let explicit_status = map.get("status").and_then(Value::as_str);
            let custom_detail = map
                .get("detail")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            let self_asserted = matches!(
                (explicit_verified, explicit_status),
                (Some(true), _) | (None, Some("verified"))
            );
            let explicit_failed = matches!(
                (explicit_verified, explicit_status),
                (Some(false) | None, Some("failed" | "error"))
            );

            if explicit_failed {
                (
                    AttestationStatus::Failed,
                    custom_detail.unwrap_or_else(|| spec.failed_default.to_string()),
                )
            } else if self_asserted && !top_level_denied {
                // Never trust self-asserted JSON booleans without local cryptographic
                // quote/signature verification (`ti-verify`).
                (
                    AttestationStatus::Unverified,
                    spec.self_asserted_unverified.to_string(),
                )
            } else {
                (
                    AttestationStatus::Unverified,
                    custom_detail.unwrap_or_else(|| {
                        if is_local {
                            spec.unverified_local.to_string()
                        } else {
                            spec.unverified_cloud.to_string()
                        }
                    }),
                )
            }
        }
        _ => (
            AttestationStatus::Unverified,
            if is_local {
                spec.unverified_local.to_string()
            } else {
                spec.unverified_cloud.to_string()
            },
        ),
    };

    AttestationStep {
        id: spec.id.to_string(),
        label: spec.label.to_string(),
        status,
        detail,
    }
}

fn evaluate_payload(
    endpoint: &str,
    is_local: bool,
    transport_kind: TransportKind,
    expected_nonce: &str,
    body: &[u8],
) -> AttestationReport {
    let effective_transport = if is_local {
        TransportKind::LoopbackLocal
    } else {
        transport_kind
    };
    let checked_at = now_iso8601();
    let Ok(payload) = serde_json::from_slice::<Value>(body) else {
        return AttestationReport {
            overall: if is_local {
                AttestationOverall::LocalDev
            } else {
                AttestationOverall::Unverified
            },
            endpoint: endpoint.to_string(),
            checked_at,
            summary: if is_local {
                "Local dev endpoint did not return a valid attestation document.".to_string()
            } else {
                "Endpoint returned an unreadable attestation response.".to_string()
            },
            steps: build_uniform_steps(
                AttestationStatus::Unverified,
                is_local,
                effective_transport,
            ),
        };
    };

    if let Some(returned_nonce) = payload.get("nonce").and_then(Value::as_str)
        && !crate::secret::ct_eq(returned_nonce.as_bytes(), expected_nonce.as_bytes())
    {
        return AttestationReport {
            overall: AttestationOverall::Error,
            endpoint: endpoint.to_string(),
            checked_at,
            summary: "Attestation response nonce did not match the fresh challenge nonce."
                .to_string(),
            steps: build_nonce_mismatch_steps(effective_transport),
        };
    }

    let top_level_denied = payload.get("verified").and_then(Value::as_bool) == Some(false);
    let mut steps = Vec::with_capacity(TOTAL_STEPS);
    steps.push(step_no_plaintext(effective_transport));
    for spec in &REMOTE_STEP_SPECS {
        steps.push(parse_remote_step(
            &payload,
            spec,
            is_local,
            top_level_denied,
        ));
    }

    let verified_count = steps
        .iter()
        .filter(|s| s.status == AttestationStatus::Verified)
        .count();

    let overall = if !is_local
        && effective_transport == TransportKind::Sealed
        && !top_level_denied
        && verified_count == TOTAL_STEPS
    {
        AttestationOverall::Verified
    } else if is_local && verified_count == 0 {
        AttestationOverall::LocalDev
    } else {
        AttestationOverall::Unverified
    };

    let summary = match overall {
        AttestationOverall::Verified => "All 4 hardware and encryption checks passed.".to_string(),
        AttestationOverall::LocalDev => {
            "Local dev endpoint is not attested (0/4 checks verified).".to_string()
        }
        _ => format!(
            "Endpoint is not fully attested ({verified_count}/{TOTAL_STEPS} checks verified)."
        ),
    };

    AttestationReport {
        overall,
        endpoint: endpoint.to_string(),
        checked_at,
        summary,
        steps,
    }
}

async fn read_capped_body(mut resp: reqwest::Response) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        let remaining = MAX_BODY_BYTES.saturating_sub(buf.len());
        if remaining == 0 {
            break;
        }
        let take = chunk.len().min(remaining);
        buf.extend_from_slice(&chunk[..take]);
        if buf.len() >= MAX_BODY_BYTES {
            break;
        }
    }
    Ok(buf)
}

async fn verify_loopback(local_endpoint: &str, nonce: &str) -> AttestationReport {
    let checked_at = now_iso8601();
    let url = match attestation_url_for(local_endpoint) {
        Ok(u) => u,
        Err(err) => {
            return AttestationReport {
                overall: AttestationOverall::LocalDev,
                endpoint: local_endpoint.to_string(),
                checked_at,
                summary: format!("Local dev endpoint is not attested: {err}"),
                steps: build_uniform_steps(
                    AttestationStatus::Unverified,
                    true,
                    TransportKind::LoopbackLocal,
                ),
            };
        }
    };

    let client = match LoopbackClient::new(USER_AGENT) {
        Ok(c) => c,
        Err(err) => {
            return AttestationReport {
                overall: AttestationOverall::Error,
                endpoint: local_endpoint.to_string(),
                checked_at,
                summary: format!("Could not initialize loopback verifier: {err}"),
                steps: build_uniform_steps(
                    AttestationStatus::Failed,
                    true,
                    TransportKind::LoopbackLocal,
                ),
            };
        }
    };

    let req = match client.get_with_query(url.clone(), &[("nonce", nonce)]) {
        Ok(r) => r.header(NONCE_HEADER, nonce).timeout(LOOPBACK_TIMEOUT),
        Err(err) => {
            return AttestationReport {
                overall: AttestationOverall::LocalDev,
                endpoint: local_endpoint.to_string(),
                checked_at,
                summary: format!("Local endpoint refused by loopback verifier: {err}"),
                steps: build_uniform_steps(
                    AttestationStatus::Unverified,
                    true,
                    TransportKind::LoopbackLocal,
                ),
            };
        }
    };

    let mut report = match req.send().await {
        Ok(resp) if resp.status().is_success() => match read_capped_body(resp).await {
            Ok(body) => evaluate_payload(
                local_endpoint,
                true,
                TransportKind::LoopbackLocal,
                nonce,
                &body,
            ),
            Err(err) => AttestationReport {
                overall: AttestationOverall::LocalDev,
                endpoint: local_endpoint.to_string(),
                checked_at,
                summary: format!("Local dev endpoint response could not be read: {err}"),
                steps: build_uniform_steps(
                    AttestationStatus::Unverified,
                    true,
                    TransportKind::LoopbackLocal,
                ),
            },
        },
        Ok(resp) => AttestationReport {
            overall: AttestationOverall::LocalDev,
            endpoint: local_endpoint.to_string(),
            checked_at,
            summary: format!(
                "Local dev endpoint returned HTTP {} for /v1/attestation. Hardware attestation is not active.",
                resp.status().as_u16()
            ),
            steps: build_uniform_steps(
                AttestationStatus::Unverified,
                true,
                TransportKind::LoopbackLocal,
            ),
        },
        Err(_) => AttestationReport {
            overall: AttestationOverall::LocalDev,
            endpoint: local_endpoint.to_string(),
            checked_at,
            summary: "Local dev endpoint is unreachable or does not expose /v1/attestation."
                .to_string(),
            steps: build_uniform_steps(
                AttestationStatus::Unverified,
                true,
                TransportKind::LoopbackLocal,
            ),
        },
    };

    // Defense in depth: cleartext HTTP loopback may never report Verified.
    if report.overall == AttestationOverall::Verified {
        report.overall = AttestationOverall::Unverified;
    }
    report
}

async fn verify_cloud_with_client(
    client: &EgressClient,
    base_url: &str,
    transport_kind: TransportKind,
    nonce: &str,
) -> AttestationReport {
    let checked_at = now_iso8601();
    let mut url = match attestation_url_for(base_url) {
        Ok(u) => u,
        Err(err) => {
            return AttestationReport {
                overall: AttestationOverall::Error,
                endpoint: base_url.to_string(),
                checked_at,
                summary: err,
                steps: build_uniform_steps(AttestationStatus::Failed, false, transport_kind),
            };
        }
    };
    url.query_pairs_mut().append_pair("nonce", nonce);

    let req = match client.get(url.clone()) {
        Ok(r) => r.header(NONCE_HEADER, nonce).timeout(CLOUD_TIMEOUT),
        Err(err) => {
            return AttestationReport {
                overall: AttestationOverall::Error,
                endpoint: base_url.to_string(),
                checked_at,
                summary: format!("Attestation probe refused: {err}"),
                steps: build_uniform_steps(AttestationStatus::Failed, false, transport_kind),
            };
        }
    };

    match req.send().await {
        Ok(resp) if resp.status().is_success() => match read_capped_body(resp).await {
            Ok(body) => evaluate_payload(base_url, false, transport_kind, nonce, &body),
            Err(err) => AttestationReport {
                overall: AttestationOverall::Error,
                endpoint: base_url.to_string(),
                checked_at,
                summary: format!("Could not read attestation response: {err}"),
                steps: build_uniform_steps(AttestationStatus::Failed, false, transport_kind),
            },
        },
        Ok(resp) => AttestationReport {
            overall: AttestationOverall::Unverified,
            endpoint: base_url.to_string(),
            checked_at,
            summary: format!(
                "Endpoint returned HTTP {} for /v1/attestation. Hardware attestation is not active on this endpoint.",
                resp.status().as_u16()
            ),
            steps: build_uniform_steps(AttestationStatus::Unverified, false, transport_kind),
        },
        Err(_) => AttestationReport {
            overall: AttestationOverall::Error,
            endpoint: base_url.to_string(),
            checked_at,
            summary: format!("Could not reach {base_url} to verify hardware attestation."),
            steps: build_uniform_steps(AttestationStatus::Failed, false, transport_kind),
        },
    }
}

/// Runs a live attestation verification check against the active configured
/// endpoint (loopback local server when configured, otherwise Texas Inference Cloud),
/// binding Step 1 strictly to `transport_kind` and sending a fresh 32-byte CSPRNG
/// challenge nonce on every call.
pub async fn verify_endpoint(
    local_endpoint: Option<&str>,
    transport_kind: TransportKind,
) -> AttestationReport {
    let nonce = match generate_challenge_nonce() {
        Ok(n) => n,
        Err(err) => {
            let is_local = local_endpoint.map(str::trim).is_some_and(|s| !s.is_empty());
            let endpoint = local_endpoint
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(CLOUD_API_BASE_URL);
            let effective = if is_local {
                TransportKind::LoopbackLocal
            } else {
                transport_kind
            };
            return AttestationReport {
                overall: AttestationOverall::Error,
                endpoint: endpoint.to_string(),
                checked_at: now_iso8601(),
                summary: err,
                steps: build_uniform_steps(AttestationStatus::Failed, is_local, effective),
            };
        }
    };

    if let Some(local) = local_endpoint.map(str::trim).filter(|s| !s.is_empty()) {
        return verify_loopback(local, &nonce).await;
    }

    match EgressClient::new(USER_AGENT) {
        Ok(client) => {
            verify_cloud_with_client(&client, CLOUD_API_BASE_URL, transport_kind, &nonce).await
        }
        Err(err) => AttestationReport {
            overall: AttestationOverall::Error,
            endpoint: CLOUD_API_BASE_URL.to_string(),
            checked_at: now_iso8601(),
            summary: format!("Could not initialize HTTPS attestation client: {err}"),
            steps: build_uniform_steps(AttestationStatus::Failed, false, transport_kind),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    use super::*;

    fn spawn_mock_server(
        status_line: &'static str,
        body: &'static str,
    ) -> (String, Arc<Mutex<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let captured = Arc::new(Mutex::new(String::new()));
        let captured_clone = captured.clone();
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req = [0u8; 4096];
                let n = stream.read(&mut req).unwrap_or(0);
                *captured_clone.lock().unwrap() = String::from_utf8_lossy(&req[..n]).into_owned();
                let resp = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        (format!("http://127.0.0.1:{port}/v1"), captured)
    }

    fn extract_nonce_from_request(raw_http: &str) -> (Option<String>, Option<String>) {
        let query_nonce = raw_http
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|path| path.split_once("nonce="))
            .map(|(_, rest)| rest.split('&').next().unwrap_or("").to_string());
        let header_nonce = raw_http.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.eq_ignore_ascii_case(NONCE_HEADER) {
                Some(value.trim().to_string())
            } else {
                None
            }
        });
        (query_nonce, header_nonce)
    }

    #[tokio::test]
    async fn loopback_never_reports_verified_even_when_server_claims_all_true() {
        let (base, req) = spawn_mock_server(
            "200 OK",
            r#"{
                "verified": true,
                "checks": {
                    "no_plaintext_leaves_device": { "verified": true, "detail": "Fake HPKE claim" },
                    "nvidia_attestation": { "verified": true, "detail": "Fake Blackwell quote" },
                    "tdx_attestation": { "verified": true, "detail": "Fake TDX Quote v4" },
                    "worker_attestation": { "verified": true, "detail": "Fake manifest" }
                }
            }"#,
        );
        // Even if a caller mistakenly passes Sealed, loopback MUST force LoopbackLocal.
        let report = verify_endpoint(Some(&base), TransportKind::Sealed).await;
        assert_eq!(report.overall, AttestationOverall::LocalDev);
        assert_ne!(report.overall, AttestationOverall::Verified);
        assert_eq!(report.steps.len(), 4);
        assert!(
            report
                .steps
                .iter()
                .all(|s| s.status == AttestationStatus::Unverified),
            "no step may be green on loopback: {:?}",
            report.steps
        );
        assert_eq!(report.steps[0].detail, DETAIL_LOOPBACK_NO_PLAINTEXT);
        assert!(report.steps[1].detail.contains("ti-verify"));
        assert!(report.steps[2].detail.contains("ti-verify"));
        assert!(report.steps[3].detail.contains("ti-verify"));

        let raw = req.lock().unwrap().clone();
        let (q_nonce, h_nonce) = extract_nonce_from_request(&raw);
        let q = q_nonce.expect("nonce query param must be sent");
        let h = h_nonce.expect("X-TI-Attestation-Nonce header must be sent");
        assert_eq!(q.len(), 64);
        assert_eq!(q, h);
    }

    #[tokio::test]
    async fn pooled_cloud_never_reports_verified_on_self_asserted_json_booleans() {
        let (base, req) = spawn_mock_server(
            "200 OK",
            r#"{
                "verified": true,
                "checks": {
                    "no_plaintext_leaves_device": { "verified": true, "detail": "Spoofed" },
                    "nvidia_attestation": { "verified": true },
                    "tdx_attestation": { "verified": true },
                    "worker_attestation": { "verified": true }
                }
            }"#,
        );
        let url = Url::parse(&base).unwrap();
        let client = EgressClient::with_test_upstream(USER_AGENT, &url).unwrap();
        let nonce = generate_challenge_nonce().unwrap();
        let report =
            verify_cloud_with_client(&client, &base, TransportKind::PooledPlainKey, &nonce).await;

        assert_eq!(report.overall, AttestationOverall::Unverified);
        assert_eq!(report.steps[0].status, AttestationStatus::Unverified);
        assert_eq!(report.steps[0].detail, DETAIL_POOLED_NO_PLAINTEXT);
        for step in &report.steps[1..] {
            assert_eq!(step.status, AttestationStatus::Unverified);
            assert!(
                step.detail.contains("ti-verify"),
                "expected ti-verify detail, got: {}",
                step.detail
            );
        }

        let raw = req.lock().unwrap().clone();
        let (q_nonce, h_nonce) = extract_nonce_from_request(&raw);
        assert_eq!(q_nonce.as_deref(), Some(nonce.as_str()));
        assert_eq!(h_nonce.as_deref(), Some(nonce.as_str()));
    }

    #[tokio::test]
    async fn sealed_transport_marks_only_step_one_verified_without_local_quote_verification() {
        let (base, _) = spawn_mock_server(
            "200 OK",
            r#"{
                "verified": true,
                "checks": {
                    "no_plaintext_leaves_device": { "verified": false },
                    "nvidia_attestation": { "verified": true },
                    "tdx_attestation": { "verified": true },
                    "worker_attestation": { "verified": true }
                }
            }"#,
        );
        let url = Url::parse(&base).unwrap();
        let client = EgressClient::with_test_upstream(USER_AGENT, &url).unwrap();
        let nonce = generate_challenge_nonce().unwrap();
        let report = verify_cloud_with_client(&client, &base, TransportKind::Sealed, &nonce).await;

        // Step 1 comes strictly from local TransportKind::Sealed, ignoring server false.
        assert_eq!(report.steps[0].status, AttestationStatus::Verified);
        assert_eq!(report.steps[0].detail, DETAIL_SEALED_NO_PLAINTEXT);
        // Steps 2-4 cannot be verified solely from self-asserted JSON booleans.
        assert!(
            report.steps[1..]
                .iter()
                .all(|s| s.status == AttestationStatus::Unverified)
        );
        assert_eq!(report.overall, AttestationOverall::Unverified);
        assert!(report.summary.contains("1/4"));
    }

    #[tokio::test]
    async fn fresh_csprng_nonce_changes_on_every_call_and_rejects_mismatch() {
        let (base1, req1) = spawn_mock_server("404 Not Found", r#"{"error":"not found"}"#);
        let (base2, req2) = spawn_mock_server("404 Not Found", r#"{"error":"not found"}"#);
        let _ = verify_endpoint(Some(&base1), TransportKind::LoopbackLocal).await;
        let _ = verify_endpoint(Some(&base2), TransportKind::LoopbackLocal).await;
        let (q1, h1) = extract_nonce_from_request(&req1.lock().unwrap());
        let (q2, h2) = extract_nonce_from_request(&req2.lock().unwrap());
        assert_eq!(q1, h1);
        assert_eq!(q2, h2);
        assert_ne!(q1, q2, "consecutive probes must use fresh CSPRNG nonces");

        // Response with wrong nonce fails verification.
        let (base_bad, _) = spawn_mock_server(
            "200 OK",
            r#"{
                "nonce": "0000000000000000000000000000000000000000000000000000000000000000",
                "verified": true,
                "checks": {
                    "nvidia_attestation": { "verified": true },
                    "tdx_attestation": { "verified": true },
                    "worker_attestation": { "verified": true }
                }
            }"#,
        );
        let url = Url::parse(&base_bad).unwrap();
        let client = EgressClient::with_test_upstream(USER_AGENT, &url).unwrap();
        let nonce = generate_challenge_nonce().unwrap();
        let report =
            verify_cloud_with_client(&client, &base_bad, TransportKind::PooledPlainKey, &nonce)
                .await;
        assert_eq!(report.overall, AttestationOverall::Error);
        assert_eq!(report.steps[0].status, AttestationStatus::Unverified);
        assert_eq!(report.steps[0].detail, DETAIL_POOLED_NO_PLAINTEXT);
        assert!(
            report.steps[1..]
                .iter()
                .all(|s| s.status == AttestationStatus::Failed)
        );
    }

    #[tokio::test]
    async fn partial_checks_preserve_failure_and_detail_without_false_green() {
        let (base, _) = spawn_mock_server(
            "200 OK",
            r#"{
                "checks": {
                    "no_plaintext_leaves_device": { "verified": true },
                    "nvidia_attestation": { "verified": true },
                    "tdx_attestation": { "verified": false, "detail": "Quote expired" },
                    "worker_attestation": { "verified": false, "status": "failed", "detail": "Bad signature" }
                }
            }"#,
        );
        let report = verify_endpoint(Some(&base), TransportKind::LoopbackLocal).await;
        assert_eq!(report.overall, AttestationOverall::LocalDev);
        assert_eq!(report.steps[0].status, AttestationStatus::Unverified);
        assert_eq!(report.steps[0].detail, DETAIL_LOOPBACK_NO_PLAINTEXT);
        assert_eq!(report.steps[1].status, AttestationStatus::Unverified);
        assert_eq!(report.steps[2].status, AttestationStatus::Unverified);
        assert_eq!(report.steps[2].detail, "Quote expired");
        assert_eq!(report.steps[3].status, AttestationStatus::Failed);
        assert_eq!(report.steps[3].detail, "Bad signature");
    }

    #[tokio::test]
    async fn local_dev_404_reports_local_dev_unverified() {
        let (base, _) = spawn_mock_server("404 Not Found", r#"{"error":"not found"}"#);
        let report = verify_endpoint(Some(&base), TransportKind::LoopbackLocal).await;
        assert_eq!(report.overall, AttestationOverall::LocalDev);
        assert!(
            report
                .steps
                .iter()
                .all(|s| s.status == AttestationStatus::Unverified)
        );
        assert_eq!(report.steps[0].detail, DETAIL_LOOPBACK_NO_PLAINTEXT);
        assert!(report.summary.contains("HTTP 404"));
    }

    #[tokio::test]
    async fn cloud_404_reports_unverified_never_green() {
        let (base, _) = spawn_mock_server("404 Not Found", r#"{"error":"not found"}"#);
        let url = Url::parse(&base).unwrap();
        let client = EgressClient::with_test_upstream(USER_AGENT, &url).unwrap();
        let nonce = generate_challenge_nonce().unwrap();
        let report =
            verify_cloud_with_client(&client, &base, TransportKind::PooledPlainKey, &nonce).await;
        assert_eq!(report.overall, AttestationOverall::Unverified);
        assert!(
            report
                .steps
                .iter()
                .all(|s| s.status == AttestationStatus::Unverified)
        );
        assert_eq!(report.steps[0].detail, DETAIL_POOLED_NO_PLAINTEXT);
    }

    #[tokio::test]
    async fn top_level_verified_false_blocks_green() {
        let (base, _) = spawn_mock_server(
            "200 OK",
            r#"{
                "verified": false,
                "checks": {
                    "no_plaintext_leaves_device": true,
                    "nvidia_attestation": true,
                    "tdx_attestation": true,
                    "worker_attestation": true
                }
            }"#,
        );
        let report = verify_endpoint(Some(&base), TransportKind::LoopbackLocal).await;
        assert_eq!(report.overall, AttestationOverall::LocalDev);
        assert!(
            report
                .steps
                .iter()
                .all(|s| s.status == AttestationStatus::Unverified)
        );
    }
}
