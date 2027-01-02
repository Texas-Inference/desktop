//! Authenticated account-plan and plan-credits fetcher (`GET /v1/account/plan`, AB-320 / AB-279).
//!
//! Security invariants:
//! - Hardcoded production endpoint (`https://console.texasinference.ai/v1/account/plan`)
//!   fetched strictly through `EgressClient` (HTTPS/443 allowlist, zero redirects, no proxy).
//! - Reads `Account::ApiKey` strictly inside Rust core; bearer header is held in
//!   `Zeroizing<String>` and validated with `HeaderValue::from_str`.
//! - Caps response body at 128 KiB on both `Content-Length` and streaming chunks;
//!   never reflects raw upstream body bytes or secrets in errors.
//! - Fails closed on invalid brand or cent-unit responses, and filters catalog plans
//!   strictly to the authenticated organization's brand.

use serde::{Deserialize, Serialize};
use ts_rs::TS;
use url::Url;
use zeroize::Zeroizing;

use crate::app::{CommandError, CommandResult};
use crate::egress::client::{EgressClient, LoopbackClient, check_loopback_url};
use crate::keychain::{Account, SecretStore};
use crate::oauth::DEFAULT_CONSOLE_BASE_URL;
use crate::secret::SecretString;

const USER_AGENT: &str = "texas-inference-desktop-account-plan/1";
const MAX_ACCOUNT_PLAN_BYTES: usize = 128 * 1024;
const ALLOWED_BRANDS: [&str; 2] = ["texas_inference", "arkadian"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../ui/src/core/types.gen.ts")]
pub struct AccountOrganization {
    pub name: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../ui/src/core/types.gen.ts")]
pub struct AccountCreditWindow {
    pub limit: String,
    pub used: String,
    pub remaining: String,
    pub request_floor: String,
    pub reset_at: String,
    pub spent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../ui/src/core/types.gen.ts")]
pub struct AccountPlanCredits {
    pub unit: String,
    pub requests_resume_at: Option<String>,
    pub weekly: Option<AccountCreditWindow>,
    pub daily: Option<AccountCreditWindow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../ui/src/core/types.gen.ts")]
pub struct AccountActivePlan {
    pub slug: String,
    pub name: String,
    pub brand: String,
    pub status: String,
    pub billing_interval_months: Option<u32>,
    pub current_period_end: Option<String>,
    pub rpm: Option<u32>,
    pub key_rpm: Option<u32>,
    pub concurrency_cap: Option<u32>,
    pub context_cap_tokens: Option<u32>,
    pub max_output_tokens: Option<u32>,
    pub monthly_allowance_credits: Option<String>,
    pub weekly_allowance_credits: Option<String>,
    pub daily_allowance_credits: Option<String>,
    pub allowance_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../ui/src/core/types.gen.ts")]
pub struct AccountCatalogPlan {
    pub slug: String,
    pub name: String,
    pub description: Option<String>,
    pub brand: String,
    pub price_monthly_usd: Option<f64>,
    pub billing_interval_months: Option<u32>,
    pub monthly_allowance_credits: Option<String>,
    pub weekly_allowance_credits: Option<String>,
    pub daily_allowance_credits: Option<String>,
    pub allowance_text: Option<String>,
    pub rpm: Option<u32>,
    pub key_rpm: Option<u32>,
    pub concurrency_cap: Option<u32>,
    pub context_cap_tokens: Option<u32>,
    pub max_output_tokens: Option<u32>,
    pub sort_order: i32,
    pub is_current: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../ui/src/core/types.gen.ts")]
pub struct AccountPlanSnapshot {
    pub as_of: String,
    pub brand: String,
    pub brand_display_name: String,
    pub organization: AccountOrganization,
    pub active_plan: Option<AccountActivePlan>,
    pub plan_credits: AccountPlanCredits,
    pub plans: Vec<AccountCatalogPlan>,
}

// Wire structs matching platform's snake_case GET /v1/account/plan response.
#[derive(Deserialize)]
struct WireOrganization {
    name: String,
    status: String,
}

#[derive(Deserialize)]
struct WireCreditWindow {
    limit: String,
    used: String,
    remaining: String,
    request_floor: String,
    reset_at: String,
    spent: bool,
}

#[derive(Deserialize)]
struct WirePlanCredits {
    unit: String,
    #[serde(default)]
    requests_resume_at: Option<String>,
    #[serde(default)]
    weekly: Option<WireCreditWindow>,
    #[serde(default)]
    daily: Option<WireCreditWindow>,
}

#[derive(Deserialize)]
struct WireActivePlan {
    slug: String,
    name: String,
    brand: String,
    status: String,
    #[serde(default)]
    billing_interval_months: Option<u32>,
    #[serde(default)]
    current_period_end: Option<String>,
    #[serde(default)]
    rpm: Option<u32>,
    #[serde(default)]
    key_rpm: Option<u32>,
    #[serde(default)]
    concurrency_cap: Option<u32>,
    #[serde(default)]
    context_cap_tokens: Option<u32>,
    #[serde(default)]
    max_output_tokens: Option<u32>,
    #[serde(default)]
    monthly_allowance_credits: Option<String>,
    #[serde(default)]
    weekly_allowance_credits: Option<String>,
    #[serde(default)]
    daily_allowance_credits: Option<String>,
    #[serde(default)]
    allowance_text: Option<String>,
}

#[derive(Deserialize)]
struct WireCatalogPlan {
    slug: String,
    name: String,
    #[serde(default)]
    description: Option<String>,
    brand: String,
    #[serde(default)]
    price_monthly_usd: Option<f64>,
    #[serde(default)]
    billing_interval_months: Option<u32>,
    #[serde(default)]
    monthly_allowance_credits: Option<String>,
    #[serde(default)]
    weekly_allowance_credits: Option<String>,
    #[serde(default)]
    daily_allowance_credits: Option<String>,
    #[serde(default)]
    allowance_text: Option<String>,
    #[serde(default)]
    rpm: Option<u32>,
    #[serde(default)]
    key_rpm: Option<u32>,
    #[serde(default)]
    concurrency_cap: Option<u32>,
    #[serde(default)]
    context_cap_tokens: Option<u32>,
    #[serde(default)]
    max_output_tokens: Option<u32>,
    #[serde(default)]
    sort_order: i32,
    #[serde(default)]
    is_current: bool,
}

#[derive(Deserialize)]
struct WireAccountPlan {
    #[serde(default)]
    object: String,
    as_of: String,
    brand: String,
    brand_display_name: String,
    organization: WireOrganization,
    #[serde(default)]
    active_plan: Option<WireActivePlan>,
    plan_credits: WirePlanCredits,
    #[serde(default)]
    plans: Vec<WireCatalogPlan>,
}

fn convert_window(w: WireCreditWindow) -> AccountCreditWindow {
    AccountCreditWindow {
        limit: w.limit,
        used: w.used,
        remaining: w.remaining,
        request_floor: w.request_floor,
        reset_at: w.reset_at,
        spent: w.spent,
    }
}

/// Parses and validates a raw JSON response from `GET /v1/account/plan`,
/// enforcing brand isolation and plan-credit units.
pub fn parse_account_plan_json(bytes: &[u8]) -> CommandResult<AccountPlanSnapshot> {
    let wire: WireAccountPlan = serde_json::from_slice(bytes).map_err(|_| {
        CommandError::new(
            "account_plan_parse",
            "Invalid JSON from account plan endpoint.",
        )
    })?;

    if !wire.object.is_empty() && wire.object != "account_plan" {
        return Err(CommandError::new(
            "account_plan_parse",
            "Unexpected payload object type from account plan endpoint.",
        ));
    }

    if !ALLOWED_BRANDS.contains(&wire.brand.as_str()) {
        return Err(CommandError::new(
            "account_plan_brand",
            "Account plan returned an unsupported brand.",
        ));
    }

    if wire.plan_credits.unit != "plan_credits" {
        return Err(CommandError::new(
            "account_plan_unit",
            "Account plan must express usage in plan_credits, never cents.",
        ));
    }

    let brand = wire.brand;
    let active_plan = wire
        .active_plan
        .filter(|p| p.brand == brand)
        .map(|p| AccountActivePlan {
            slug: p.slug,
            name: p.name,
            brand: p.brand,
            status: p.status,
            billing_interval_months: p.billing_interval_months,
            current_period_end: p.current_period_end,
            rpm: p.rpm,
            key_rpm: p.key_rpm,
            concurrency_cap: p.concurrency_cap,
            context_cap_tokens: p.context_cap_tokens,
            max_output_tokens: p.max_output_tokens,
            monthly_allowance_credits: p.monthly_allowance_credits,
            weekly_allowance_credits: p.weekly_allowance_credits,
            daily_allowance_credits: p.daily_allowance_credits,
            allowance_text: p.allowance_text,
        });

    let plans = wire
        .plans
        .into_iter()
        .filter(|p| ti_break!("account-plan-cross-brand-leak") || p.brand == brand)
        .map(|p| AccountCatalogPlan {
            slug: p.slug,
            name: p.name,
            description: p.description,
            brand: p.brand,
            price_monthly_usd: p.price_monthly_usd,
            billing_interval_months: p.billing_interval_months,
            monthly_allowance_credits: p.monthly_allowance_credits,
            weekly_allowance_credits: p.weekly_allowance_credits,
            daily_allowance_credits: p.daily_allowance_credits,
            allowance_text: p.allowance_text,
            rpm: p.rpm,
            key_rpm: p.key_rpm,
            concurrency_cap: p.concurrency_cap,
            context_cap_tokens: p.context_cap_tokens,
            max_output_tokens: p.max_output_tokens,
            sort_order: p.sort_order,
            is_current: p.is_current,
        })
        .collect();

    Ok(AccountPlanSnapshot {
        as_of: wire.as_of,
        brand,
        brand_display_name: wire.brand_display_name,
        organization: AccountOrganization {
            name: wire.organization.name,
            status: wire.organization.status,
        },
        active_plan,
        plan_credits: AccountPlanCredits {
            unit: wire.plan_credits.unit,
            requests_resume_at: wire.plan_credits.requests_resume_at,
            weekly: wire.plan_credits.weekly.map(convert_window),
            daily: wire.plan_credits.daily.map(convert_window),
        },
        plans,
    })
}

/// Fetches the authenticated organization's brand, active plan, plan credits,
/// and brand-filtered plans from `https://console.texasinference.ai/v1/account/plan`.
pub async fn fetch_account_plan_default(
    secrets: &dyn SecretStore,
) -> CommandResult<AccountPlanSnapshot> {
    let api_key = secrets.get(&Account::ApiKey).map_err(|_| {
        CommandError::new(
            "no_api_key",
            "Sign in with Texas Inference or save an API key to view your plan.",
        )
    })?;
    fetch_account_plan_inner(DEFAULT_CONSOLE_BASE_URL, false, &api_key).await
}

/// Fetches the authenticated account plan using an API key already read from
/// the OS keychain inside Rust core.
pub async fn fetch_account_plan_with_secret(
    api_key: &SecretString,
) -> CommandResult<AccountPlanSnapshot> {
    fetch_account_plan_inner(DEFAULT_CONSOLE_BASE_URL, false, api_key).await
}

/// Test-only loopback helper for `GET /v1/account/plan`. Gated to test builds so
/// production code can only hit `DEFAULT_CONSOLE_BASE_URL`.
#[cfg(any(test, feature = "test-upstream"))]
pub async fn fetch_account_plan_with_base(
    console_base_url: &str,
    allow_loopback_http: bool,
    secrets: &dyn SecretStore,
) -> CommandResult<AccountPlanSnapshot> {
    let api_key = secrets.get(&Account::ApiKey).map_err(|_| {
        CommandError::new(
            "no_api_key",
            "Sign in with Texas Inference or save an API key to view your plan.",
        )
    })?;
    fetch_account_plan_inner(console_base_url, allow_loopback_http, &api_key).await
}

async fn fetch_account_plan_inner(
    console_base_url: &str,
    allow_loopback_http: bool,
    api_key: &SecretString,
) -> CommandResult<AccountPlanSnapshot> {
    let trimmed = console_base_url.trim().trim_end_matches('/');
    let url = Url::parse(&format!("{trimmed}/v1/account/plan"))
        .map_err(|e| CommandError::new("account_plan_url", format!("invalid console URL: {e}")))?;

    let bearer = Zeroizing::new(format!("Bearer {}", api_key.expose().trim()));
    let auth_header = reqwest::header::HeaderValue::from_str(&bearer).map_err(|_| {
        CommandError::new(
            "invalid_api_key",
            "Saved API key contains invalid header characters.",
        )
    })?;

    let req = if allow_loopback_http {
        check_loopback_url(&url).map_err(|e| CommandError::new("egress_refused", e.to_string()))?;
        let client = LoopbackClient::new(USER_AGENT)
            .map_err(|e| CommandError::new("account_plan_http", e.to_string()))?;
        client
            .get(url)
            .map_err(|e| CommandError::new("egress_refused", e.to_string()))?
    } else {
        let client = EgressClient::new(USER_AGENT)
            .map_err(|e| CommandError::new("account_plan_http", e.to_string()))?;
        client
            .get(url)
            .map_err(|e| CommandError::new("egress_refused", e.to_string()))?
    };

    let mut resp = req
        .header(reqwest::header::AUTHORIZATION, auth_header)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|_| {
            CommandError::new(
                "account_plan_network",
                "Cannot reach Texas Inference Console to load plan details.",
            )
        })?;
    drop(bearer);

    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err(CommandError::new(
            "account_plan_unauthenticated",
            "Your session or API key was rejected (HTTP 401). Sign in again.",
        ));
    }
    if status == reqwest::StatusCode::FORBIDDEN {
        return Err(CommandError::new(
            "account_plan_forbidden",
            "Your organization is currently suspended (HTTP 403).",
        ));
    }
    if !status.is_success() {
        return Err(CommandError::new(
            "account_plan_http",
            format!("Could not load account plan (HTTP {}).", status.as_u16()),
        ));
    }

    if let Some(len) = resp.content_length()
        && len as usize > MAX_ACCOUNT_PLAN_BYTES
    {
        return Err(CommandError::new(
            "account_plan_size",
            "Account plan response exceeded size limit.",
        ));
    }

    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|_| {
        CommandError::new(
            "account_plan_network",
            "Failed reading account plan response.",
        )
    })? {
        if body.len().saturating_add(chunk.len()) > MAX_ACCOUNT_PLAN_BYTES {
            return Err(CommandError::new(
                "account_plan_size",
                "Account plan response exceeded size limit.",
            ));
        }
        body.extend_from_slice(&chunk);
    }

    parse_account_plan_json(&body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keychain::MemoryStore;
    use crate::secret::SecretString;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn sample_payload_with_mixed_brands() -> serde_json::Value {
        serde_json::json!({
            "object": "account_plan",
            "as_of": "2026-12-31T18:00:00.000Z",
            "brand": "texas_inference",
            "brand_display_name": "Texas Inference",
            "organization": {
                "name": "Demo Org",
                "status": "active"
            },
            "active_plan": {
                "slug": "pro",
                "name": "Pro",
                "brand": "texas_inference",
                "status": "ACTIVE",
                "billing_interval_months": 1,
                "current_period_end": "2027-01-31T00:00:00.000Z",
                "rpm": 60,
                "key_rpm": 30,
                "concurrency_cap": 4,
                "context_cap_tokens": 131072,
                "max_output_tokens": 16384,
                "monthly_allowance_credits": "8000000",
                "weekly_allowance_credits": "1847575",
                "daily_allowance_credits": null,
                "allowance_text": "8,000,000 plan credits a month"
            },
            "plan_credits": {
                "unit": "plan_credits",
                "requests_resume_at": null,
                "weekly": {
                    "limit": "1847575",
                    "used": "247575",
                    "remaining": "1600000",
                    "request_floor": "5000",
                    "reset_at": "2027-01-04T00:00:00.000Z",
                    "spent": false
                },
                "daily": null
            },
            "plans": [
                {
                    "slug": "starter",
                    "name": "Starter",
                    "description": "Starter coding plan",
                    "brand": "texas_inference",
                    "price_monthly_usd": 30.0,
                    "billing_interval_months": 1,
                    "monthly_allowance_credits": "3000000",
                    "weekly_allowance_credits": "692841",
                    "daily_allowance_credits": null,
                    "allowance_text": "3,000,000 plan credits a month",
                    "rpm": 40,
                    "key_rpm": 20,
                    "concurrency_cap": 3,
                    "context_cap_tokens": 131072,
                    "max_output_tokens": 16384,
                    "sort_order": 1,
                    "is_current": false
                },
                {
                    "slug": "ark-starter",
                    "name": "Arkadian Starter",
                    "description": "Other brand plan that must never surface",
                    "brand": "arkadian",
                    "price_monthly_usd": 30.0,
                    "billing_interval_months": 1,
                    "monthly_allowance_credits": "3000000",
                    "weekly_allowance_credits": "692841",
                    "daily_allowance_credits": null,
                    "allowance_text": "3,000,000 plan credits a month",
                    "rpm": 40,
                    "key_rpm": 20,
                    "concurrency_cap": 3,
                    "context_cap_tokens": 131072,
                    "max_output_tokens": 16384,
                    "sort_order": 2,
                    "is_current": false
                }
            ]
        })
    }

    #[test]
    fn filters_out_cross_brand_plans_and_preserves_plan_credits() {
        let bytes = serde_json::to_vec(&sample_payload_with_mixed_brands()).unwrap();
        let snap = parse_account_plan_json(&bytes).unwrap();
        assert_eq!(snap.brand, "texas_inference");
        assert_eq!(snap.plan_credits.unit, "plan_credits");
        assert!(snap.plan_credits.daily.is_none());
        assert_eq!(
            snap.plan_credits.weekly.as_ref().unwrap().remaining,
            "1600000"
        );
        assert_eq!(snap.plans.len(), 1);
        assert!(snap.plans.iter().all(|p| p.brand == "texas_inference"));
    }

    #[test]
    fn rejects_cent_unit_and_unknown_brand_fail_closed() {
        let mut bad_unit = sample_payload_with_mixed_brands();
        bad_unit["plan_credits"]["unit"] = serde_json::json!("cents");
        let err = parse_account_plan_json(&serde_json::to_vec(&bad_unit).unwrap()).unwrap_err();
        assert_eq!(err.code, "account_plan_unit");

        let mut bad_brand = sample_payload_with_mixed_brands();
        bad_brand["brand"] = serde_json::json!("unknown_brand");
        let err = parse_account_plan_json(&serde_json::to_vec(&bad_brand).unwrap()).unwrap_err();
        assert_eq!(err.code, "account_plan_brand");
    }

    #[tokio::test]
    async fn fetches_account_plan_with_bearer_header_over_loopback() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let payload = serde_json::to_string(&sample_payload_with_mixed_brands()).unwrap();
        let synthetic_token = ["ti", "sk", "test", "secret", "token"].join("_");
        let expected_auth = format!("authorization: bearer {synthetic_token}");
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = vec![0u8; 4096];
            let n = sock.read(&mut req_buf).await.unwrap();
            let req_text = String::from_utf8_lossy(&req_buf[..n]).to_string();
            assert!(req_text.starts_with("GET /v1/account/plan "));
            assert!(req_text.to_ascii_lowercase().contains(&expected_auth));
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                payload.len(),
                payload
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let secrets = MemoryStore::default();
        secrets
            .set(&Account::ApiKey, &SecretString::new(synthetic_token))
            .unwrap();

        let base = format!("http://127.0.0.1:{}", addr.port());
        let snap = fetch_account_plan_with_base(&base, true, &secrets)
            .await
            .unwrap();
        server.await.unwrap();
        assert_eq!(snap.brand, "texas_inference");
        assert_eq!(snap.plans.len(), 1);
        assert_eq!(snap.plans[0].slug, "starter");
    }
}
