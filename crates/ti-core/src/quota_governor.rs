//! Quota-Aware Concurrency Governor (RFC-1 L1).
//!
//! Enforces `BillingMode` fail-closed guards (zero pay-per-token bleed by
//! default), dynamic frontier concurrency caps (1 to 3 slots), configurable
//! local Ollama overflow slots (default 2, uncapped by API quota), `HTTP 429`
//! pause-until-reset sleeping with zero retry storms, and atomic
//! `<app_data>/quota-state.json` persistence.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use crate::clock;
pub use crate::events::BillingMode;
use crate::events::{CoreEvent, EventSink};
use crate::store::atomic::write_atomic_0600;
use crate::transport::RateLimitMeta;
pub use crate::transport::pooled::MAX_PAUSE_MS;

pub const MIN_FRONTIER_SLOTS: u32 = 1;
pub const DEFAULT_FRONTIER_SLOTS: u32 = 2;
pub const MAX_FRONTIER_SLOTS: u32 = 3;
pub const DEFAULT_LOCAL_SLOTS: u32 = 2;
pub const DEFAULT_RESUME_JITTER_MS: u64 = 2_000;
const BASE_BACKOFF_MS: u64 = 1_000;
const MAX_BACKOFF_MS: u64 = 64_000;

/// Coding-plan pacing tier matching `CodingPlanPanel.tsx`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PacingStatus {
    Under,
    #[default]
    OnTrack,
    Elevated,
    Capped,
}

/// Persisted state stored atomically in `<app_data>/quota-state.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaState {
    #[serde(default)]
    pub billing_mode: BillingMode,
    #[serde(default)]
    pub frontier_paused_until_ms: Option<u64>,
    #[serde(default)]
    pub consecutive_429s: u32,
    #[serde(default = "default_frontier_slots")]
    pub frontier_slots_max: u32,
    #[serde(default = "default_local_slots")]
    pub local_slots_max: u32,
    #[serde(default)]
    pub daily_used_tokens: u64,
    #[serde(default)]
    pub daily_limit_tokens: u64,
    #[serde(default)]
    pub weekly_used_tokens: u64,
    #[serde(default)]
    pub weekly_limit_tokens: u64,
    #[serde(default)]
    pub monthly_used_tokens: u64,
    #[serde(default)]
    pub monthly_limit_tokens: u64,
    #[serde(default)]
    pub remaining_requests: Option<u64>,
    #[serde(default)]
    pub remaining_tokens: Option<u64>,
    #[serde(default)]
    pub pacing: PacingStatus,
    #[serde(default)]
    pub updated_at_ms: u64,
}

fn default_frontier_slots() -> u32 {
    DEFAULT_FRONTIER_SLOTS
}

fn default_local_slots() -> u32 {
    DEFAULT_LOCAL_SLOTS
}

impl Default for QuotaState {
    fn default() -> Self {
        Self {
            billing_mode: BillingMode::CodingPlan,
            frontier_paused_until_ms: None,
            consecutive_429s: 0,
            frontier_slots_max: DEFAULT_FRONTIER_SLOTS,
            local_slots_max: DEFAULT_LOCAL_SLOTS,
            daily_used_tokens: 0,
            daily_limit_tokens: 0,
            weekly_used_tokens: 0,
            weekly_limit_tokens: 0,
            monthly_used_tokens: 0,
            monthly_limit_tokens: 0,
            remaining_requests: None,
            remaining_tokens: None,
            pacing: PacingStatus::OnTrack,
            updated_at_ms: 0,
        }
    }
}

impl QuotaState {
    pub fn daily_pct(&self) -> u8 {
        pct(self.daily_used_tokens, self.daily_limit_tokens)
    }

    pub fn weekly_pct(&self) -> u8 {
        pct(self.weekly_used_tokens, self.weekly_limit_tokens)
    }

    pub fn monthly_pct(&self) -> u8 {
        pct(self.monthly_used_tokens, self.monthly_limit_tokens)
    }

    /// True when any configured coding-plan window has reached 100% or pacing
    /// is explicitly `Capped`.
    pub fn is_window_exhausted(&self) -> bool {
        self.pacing == PacingStatus::Capped
            || (self.daily_limit_tokens > 0 && self.daily_used_tokens >= self.daily_limit_tokens)
            || (self.weekly_limit_tokens > 0 && self.weekly_used_tokens >= self.weekly_limit_tokens)
            || (self.monthly_limit_tokens > 0
                && self.monthly_used_tokens >= self.monthly_limit_tokens)
    }
}

fn pct(used: u64, limit: u64) -> u8 {
    if limit == 0 {
        return 0;
    }
    let ratio = u128::from(used).saturating_mul(100) / u128::from(limit);
    ratio.min(100) as u8
}

/// Computes the target frontier concurrency cap (1..=3) from pacing status and
/// remaining window headroom (RFC 6.2.4).
pub fn recommended_frontier_slots(pacing: PacingStatus, daily_pct: u8, monthly_pct: u8) -> u32 {
    match pacing {
        // Scale to 3 when remaining window > 60% (used < 40%) and pacing is under.
        PacingStatus::Under if daily_pct < 40 && monthly_pct < 40 => MAX_FRONTIER_SLOTS,
        PacingStatus::Under | PacingStatus::OnTrack => DEFAULT_FRONTIER_SLOTS,
        PacingStatus::Elevated | PacingStatus::Capped => MIN_FRONTIER_SLOTS,
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct QuotaRequest {
    pub is_autonomous: bool,
    pub allow_pay_per_token: bool,
    pub local_eligible: bool,
    pub has_local_transport: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum QuotaError {
    #[error("{0}")]
    BillingModeRefused(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlotPool {
    Frontier,
    Local,
}

/// RAII guard holding one active frontier or local slot. Dropping the permit
/// releases the slot, wakes waiting tasks, and emits `CoreEvent::QuotaUpdated`.
#[derive(Debug)]
pub struct SlotPermit {
    inner: Arc<Inner>,
    pool: SlotPool,
}

impl Drop for SlotPermit {
    fn drop(&mut self) {
        let event = {
            let mut guard = crate::lock(&self.inner.state);
            match self.pool {
                SlotPool::Frontier => {
                    guard.frontier_slots_active = guard.frontier_slots_active.saturating_sub(1);
                }
                SlotPool::Local => {
                    guard.local_slots_active = guard.local_slots_active.saturating_sub(1);
                }
            }
            guard.to_event()
        };
        self.inner.notify.notify_waiters();
        self.inner.events.emit(event);
    }
}

#[derive(Debug)]
pub enum SlotGrant {
    Frontier(SlotPermit),
    Local(SlotPermit),
}

impl SlotGrant {
    pub fn is_local(&self) -> bool {
        matches!(self, SlotGrant::Local(_))
    }

    pub fn is_frontier(&self) -> bool {
        matches!(self, SlotGrant::Frontier(_))
    }
}

/// Live snapshot of governor counters and limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotaSnapshot {
    pub billing_mode: BillingMode,
    pub frontier_slots_active: u32,
    pub frontier_slots_max: u32,
    pub frontier_paused_until_ms: Option<u64>,
    pub local_slots_active: u32,
    pub local_slots_max: u32,
    pub daily_pct: u8,
    pub weekly_pct: u8,
    pub monthly_pct: u8,
    pub pacing: PacingStatus,
}

#[derive(Debug)]
struct RuntimeState {
    persisted: QuotaState,
    frontier_slots_active: u32,
    local_slots_active: u32,
    generation: u64,
}

impl RuntimeState {
    fn to_event(&self) -> CoreEvent {
        CoreEvent::QuotaUpdated {
            billing_mode: self.persisted.billing_mode,
            frontier_slots_active: self.frontier_slots_active,
            frontier_slots_max: self.persisted.frontier_slots_max,
            frontier_paused_until_ms: self.persisted.frontier_paused_until_ms,
            local_slots_active: self.local_slots_active,
            local_slots_max: self.persisted.local_slots_max,
            daily_pct: self.persisted.daily_pct(),
            weekly_pct: self.persisted.weekly_pct(),
            monthly_pct: self.persisted.monthly_pct(),
        }
    }

    fn snapshot(&self) -> QuotaSnapshot {
        QuotaSnapshot {
            billing_mode: self.persisted.billing_mode,
            frontier_slots_active: self.frontier_slots_active,
            frontier_slots_max: self.persisted.frontier_slots_max,
            frontier_paused_until_ms: self.persisted.frontier_paused_until_ms,
            local_slots_active: self.local_slots_active,
            local_slots_max: self.persisted.local_slots_max,
            daily_pct: self.persisted.daily_pct(),
            weekly_pct: self.persisted.weekly_pct(),
            monthly_pct: self.persisted.monthly_pct(),
            pacing: self.persisted.pacing,
        }
    }
}

struct Inner {
    state: Mutex<RuntimeState>,
    /// Serializes disk persistence and tracks the highest persisted generation
    /// so out-of-order snapshots can never overwrite newer state.
    persist_gen: Mutex<u64>,
    notify: Notify,
    state_path: Option<PathBuf>,
    events: Arc<dyn EventSink>,
    resume_jitter_ms: u64,
}

impl std::fmt::Debug for Inner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QuotaGovernorInner")
            .field("state_path", &self.state_path)
            .field("resume_jitter_ms", &self.resume_jitter_ms)
            .finish()
    }
}

/// Central concurrency and quota governor shared by `ModelProxy` and the Loop
/// Engine.
#[derive(Clone, Debug)]
pub struct QuotaGovernor {
    inner: Arc<Inner>,
}

impl QuotaGovernor {
    pub fn new(state_path: Option<PathBuf>, events: Arc<dyn EventSink>) -> Self {
        Self::with_jitter(state_path, events, DEFAULT_RESUME_JITTER_MS)
    }

    pub fn with_jitter(
        state_path: Option<PathBuf>,
        events: Arc<dyn EventSink>,
        resume_jitter_ms: u64,
    ) -> Self {
        let now_ms = clock::now_millis();
        let mut persisted = state_path
            .as_deref()
            .and_then(load_state)
            .unwrap_or_default();
        persisted.frontier_slots_max = persisted
            .frontier_slots_max
            .clamp(MIN_FRONTIER_SLOTS, MAX_FRONTIER_SLOTS);
        persisted.local_slots_max = persisted.local_slots_max.max(1);
        persisted.frontier_paused_until_ms = persisted.frontier_paused_until_ms.and_then(|until| {
            if until <= now_ms {
                None
            } else {
                Some(until.min(now_ms.saturating_add(MAX_PAUSE_MS)))
            }
        });
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(RuntimeState {
                    persisted,
                    frontier_slots_active: 0,
                    local_slots_active: 0,
                    generation: 0,
                }),
                persist_gen: Mutex::new(0),
                notify: Notify::new(),
                state_path,
                events,
                resume_jitter_ms,
            }),
        }
    }

    pub fn snapshot(&self) -> QuotaSnapshot {
        crate::lock(&self.inner.state).snapshot()
    }

    pub fn state(&self) -> QuotaState {
        crate::lock(&self.inner.state).persisted.clone()
    }

    pub fn set_billing_mode(&self, mode: BillingMode) {
        let (generation, persisted, event) = {
            let mut guard = crate::lock(&self.inner.state);
            guard.persisted.billing_mode = mode;
            guard.persisted.updated_at_ms = clock::now_millis();
            guard.generation = guard.generation.saturating_add(1);
            (guard.generation, guard.persisted.clone(), guard.to_event())
        };
        self.persist(generation, &persisted);
        self.inner.events.emit(event);
    }

    pub fn set_frontier_slots_max(&self, max: u32) {
        let clamped = max.clamp(MIN_FRONTIER_SLOTS, MAX_FRONTIER_SLOTS);
        let (generation, persisted, event) = {
            let mut guard = crate::lock(&self.inner.state);
            guard.persisted.frontier_slots_max = clamped;
            guard.persisted.updated_at_ms = clock::now_millis();
            guard.generation = guard.generation.saturating_add(1);
            (guard.generation, guard.persisted.clone(), guard.to_event())
        };
        self.inner.notify.notify_waiters();
        self.persist(generation, &persisted);
        self.inner.events.emit(event);
    }

    pub fn set_local_slots_max(&self, max: u32) {
        let clamped = max.max(1);
        let (generation, persisted, event) = {
            let mut guard = crate::lock(&self.inner.state);
            guard.persisted.local_slots_max = clamped;
            guard.persisted.updated_at_ms = clock::now_millis();
            guard.generation = guard.generation.saturating_add(1);
            (guard.generation, guard.persisted.clone(), guard.to_event())
        };
        self.inner.notify.notify_waiters();
        self.persist(generation, &persisted);
        self.inner.events.emit(event);
    }

    /// Updates coding-plan window usage and dynamically scales frontier slots
    /// between `1` and `3`.
    #[allow(clippy::too_many_arguments)]
    pub fn update_usage(
        &self,
        daily_used: u64,
        daily_limit: u64,
        weekly_used: u64,
        weekly_limit: u64,
        monthly_used: u64,
        monthly_limit: u64,
        pacing: PacingStatus,
    ) {
        let (generation, persisted, event) = {
            let mut guard = crate::lock(&self.inner.state);
            guard.persisted.daily_used_tokens = daily_used;
            guard.persisted.daily_limit_tokens = daily_limit;
            guard.persisted.weekly_used_tokens = weekly_used;
            guard.persisted.weekly_limit_tokens = weekly_limit;
            guard.persisted.monthly_used_tokens = monthly_used;
            guard.persisted.monthly_limit_tokens = monthly_limit;
            guard.persisted.pacing = pacing;
            let daily_pct = guard.persisted.daily_pct();
            let monthly_pct = guard.persisted.monthly_pct();
            guard.persisted.frontier_slots_max =
                recommended_frontier_slots(pacing, daily_pct, monthly_pct);
            guard.persisted.updated_at_ms = clock::now_millis();
            guard.generation = guard.generation.saturating_add(1);
            (guard.generation, guard.persisted.clone(), guard.to_event())
        };
        self.inner.notify.notify_waiters();
        self.persist(generation, &persisted);
        self.inner.events.emit(event);
    }

    /// Records rate-limit headers from an upstream frontier response. On
    /// `HTTP 429` or `remaining_requests == Some(0)`, parks frontier workers
    /// until `reset_at_ms` (or exponential backoff when headers are absent).
    pub fn record_frontier_response(&self, status: u16, meta: &RateLimitMeta) {
        self.record_frontier_response_at(status, meta, clock::now_millis());
    }

    /// Deterministic version of [`Self::record_frontier_response`] for tests.
    pub fn record_frontier_response_at(&self, status: u16, meta: &RateLimitMeta, now_ms: u64) {
        let max_reset = now_ms.saturating_add(MAX_PAUSE_MS);
        let (generation, persisted, event) = {
            let mut guard = crate::lock(&self.inner.state);
            if let Some(rem) = meta.remaining_requests {
                guard.persisted.remaining_requests = Some(rem);
            }
            if let Some(rem) = meta.remaining_tokens {
                guard.persisted.remaining_tokens = Some(rem);
            }
            if status == 429 || meta.remaining_requests == Some(0) {
                let reset_at = if let Some(ts) = meta.reset_at_ms.filter(|&ts| ts > now_ms) {
                    ts.min(max_reset)
                } else if let Some(ms) = meta.retry_after_ms.filter(|&ms| ms > 0) {
                    now_ms.saturating_add(ms.min(MAX_PAUSE_MS)).min(max_reset)
                } else {
                    let shift = guard.persisted.consecutive_429s.min(6);
                    let backoff = BASE_BACKOFF_MS
                        .saturating_mul(1u64 << shift)
                        .min(MAX_BACKOFF_MS);
                    now_ms.saturating_add(backoff).min(max_reset)
                };
                let merged = guard
                    .persisted
                    .frontier_paused_until_ms
                    .map_or(reset_at, |existing| existing.max(reset_at))
                    .min(max_reset);
                guard.persisted.frontier_paused_until_ms = Some(merged);
                guard.persisted.consecutive_429s =
                    guard.persisted.consecutive_429s.saturating_add(1);
            } else if (200..300).contains(&status) {
                guard.persisted.consecutive_429s = 0;
                if guard
                    .persisted
                    .frontier_paused_until_ms
                    .is_some_and(|until| now_ms >= until)
                {
                    guard.persisted.frontier_paused_until_ms = None;
                }
            }
            guard.persisted.updated_at_ms = now_ms;
            guard.generation = guard.generation.saturating_add(1);
            (guard.generation, guard.persisted.clone(), guard.to_event())
        };
        self.inner.notify.notify_waiters();
        self.persist(generation, &persisted);
        self.inner.events.emit(event);
    }

    /// Returns remaining pause milliseconds at `now_ms`, or `0` if frontier is
    /// not paused.
    pub fn frontier_pause_remaining_ms(&self, now_ms: u64) -> u64 {
        let guard = crate::lock(&self.inner.state);
        guard
            .persisted
            .frontier_paused_until_ms
            .map_or(0, |until| until.saturating_sub(now_ms))
    }

    /// Acquires a frontier or local overflow slot for a request.
    ///
    /// - Refuses autonomous requests fail-closed when `BillingMode::PayPerToken`
    ///   is active without `allow_pay_per_token`, or when a `CodingPlan` window
    ///   is exhausted without local overflow or explicit opt-in.
    /// - When frontier is 429-paused, routes `local_eligible` requests to the
    ///   local pool immediately with zero wait, and sleeps non-local requests
    ///   until `frontier_paused_until_ms + resume_jitter_ms` with zero retries.
    /// - Enforces the dynamic frontier concurrency cap (`1..=3`).
    pub async fn acquire(&self, req: QuotaRequest) -> Result<SlotGrant, QuotaError> {
        loop {
            let now_ms = clock::now_millis();
            // Register the waiter BEFORE acquiring the state mutex so a
            // concurrent `notify_waiters()` cannot be lost between unlock and await.
            let notified = self.inner.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let action = {
                let mut guard = crate::lock(&self.inner.state);
                if req.is_autonomous {
                    match guard.persisted.billing_mode {
                        BillingMode::PayPerToken if !req.allow_pay_per_token => {
                            AcquireAction::Refuse(
                                "autonomous loop refused: pay-per-token billing requires explicit per-ticket opt-in".into(),
                            )
                        }
                        BillingMode::CodingPlan
                            if guard.persisted.is_window_exhausted() && !req.allow_pay_per_token =>
                        {
                            if req.local_eligible && req.has_local_transport {
                                AcquireAction::RouteLocal
                            } else {
                                AcquireAction::Refuse(
                                    "autonomous loop refused: coding plan window exhausted and pay-per-token fallback is disabled".into(),
                                )
                            }
                        }
                        _ => check_pause_and_slot(
                            &mut guard,
                            req,
                            now_ms,
                            self.inner.resume_jitter_ms,
                        ),
                    }
                } else {
                    check_pause_and_slot(&mut guard, req, now_ms, self.inner.resume_jitter_ms)
                }
            };

            match action {
                AcquireAction::GrantFrontier(event) => {
                    self.inner.events.emit(*event);
                    return Ok(SlotGrant::Frontier(SlotPermit {
                        inner: self.inner.clone(),
                        pool: SlotPool::Frontier,
                    }));
                }
                AcquireAction::RouteLocal => {
                    let permit = self.acquire_local().await;
                    return Ok(SlotGrant::Local(permit));
                }
                AcquireAction::SleepMs(ms) => {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                }
                AcquireAction::WaitSlot => {
                    notified.await;
                }
                AcquireAction::Refuse(msg) => {
                    return Err(QuotaError::BillingModeRefused(msg));
                }
            }
        }
    }

    /// Acquires a local Ollama slot (uncapped by API quota, bounded only by
    /// `local_slots_max`).
    pub async fn acquire_local(&self) -> SlotPermit {
        loop {
            let notified = self.inner.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let acquired = {
                let mut guard = crate::lock(&self.inner.state);
                if guard.local_slots_active < guard.persisted.local_slots_max {
                    guard.local_slots_active += 1;
                    Some(guard.to_event())
                } else {
                    None
                }
            };
            if let Some(event) = acquired {
                self.inner.events.emit(event);
                return SlotPermit {
                    inner: self.inner.clone(),
                    pool: SlotPool::Local,
                };
            }
            notified.await;
        }
    }

    fn persist(&self, generation: u64, state: &QuotaState) {
        let Some(path) = &self.inner.state_path else {
            return;
        };
        let mut last_gen = crate::lock(&self.inner.persist_gen);
        if generation <= *last_gen {
            return;
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(state) {
            if let Err(err) = write_atomic_0600(path, &bytes) {
                tracing::warn!(error = %err, path = %path.display(), "failed to persist quota-state.json");
            } else {
                *last_gen = generation;
            }
        }
    }
}

fn check_pause_and_slot(
    guard: &mut RuntimeState,
    req: QuotaRequest,
    now_ms: u64,
    resume_jitter_ms: u64,
) -> AcquireAction {
    if let Some(until) = guard.persisted.frontier_paused_until_ms {
        let wake_at = until.saturating_add(resume_jitter_ms);
        if now_ms < wake_at {
            if req.local_eligible && req.has_local_transport {
                return AcquireAction::RouteLocal;
            }
            return AcquireAction::SleepMs(wake_at.saturating_sub(now_ms).min(MAX_PAUSE_MS));
        }
        guard.persisted.frontier_paused_until_ms = None;
    }
    if guard.frontier_slots_active < guard.persisted.frontier_slots_max {
        guard.frontier_slots_active += 1;
        return AcquireAction::GrantFrontier(Box::new(guard.to_event()));
    }
    AcquireAction::WaitSlot
}

enum AcquireAction {
    GrantFrontier(Box<CoreEvent>),
    RouteLocal,
    SleepMs(u64),
    WaitSlot,
    Refuse(String),
}

fn load_state(path: &Path) -> Option<QuotaState> {
    let raw = std::fs::read(path).ok()?;
    serde_json::from_slice(&raw).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::CaptureSink;

    fn make_governor(path: Option<PathBuf>) -> (QuotaGovernor, CaptureSink) {
        let sink = CaptureSink::default();
        let gov = QuotaGovernor::with_jitter(path, Arc::new(sink.clone()), 0);
        (gov, sink)
    }

    #[tokio::test]
    async fn billing_mode_fail_closed_refuses_pay_per_token_without_opt_in() {
        let (gov, _sink) = make_governor(None);
        gov.set_billing_mode(BillingMode::PayPerToken);

        let err = gov
            .acquire(QuotaRequest {
                is_autonomous: true,
                allow_pay_per_token: false,
                local_eligible: false,
                has_local_transport: false,
            })
            .await
            .unwrap_err();
        assert!(matches!(err, QuotaError::BillingModeRefused(_)));

        // Explicit per-ticket opt-in is permitted.
        let grant = gov
            .acquire(QuotaRequest {
                is_autonomous: true,
                allow_pay_per_token: true,
                local_eligible: false,
                has_local_transport: false,
            })
            .await
            .unwrap();
        assert!(grant.is_frontier());
    }

    #[tokio::test]
    async fn coding_plan_exhausted_refuses_pay_per_token_and_overflows_local() {
        let (gov, _sink) = make_governor(None);
        gov.set_billing_mode(BillingMode::CodingPlan);
        gov.update_usage(1000, 1000, 1000, 5000, 1000, 20000, PacingStatus::Capped);

        // Non-local-eligible refuses fail-closed instead of bleeding pay-per-token.
        let err = gov
            .acquire(QuotaRequest {
                is_autonomous: true,
                allow_pay_per_token: false,
                local_eligible: false,
                has_local_transport: true,
            })
            .await
            .unwrap_err();
        assert!(matches!(err, QuotaError::BillingModeRefused(_)));

        // Local-eligible overflows immediately to local pool.
        let grant = gov
            .acquire(QuotaRequest {
                is_autonomous: true,
                allow_pay_per_token: false,
                local_eligible: true,
                has_local_transport: true,
            })
            .await
            .unwrap();
        assert!(grant.is_local());
    }

    #[test]
    fn slot_scaling_matches_pacing_tiers() {
        assert_eq!(recommended_frontier_slots(PacingStatus::Under, 20, 25), 3);
        assert_eq!(recommended_frontier_slots(PacingStatus::Under, 50, 25), 2);
        assert_eq!(recommended_frontier_slots(PacingStatus::OnTrack, 20, 20), 2);
        assert_eq!(
            recommended_frontier_slots(PacingStatus::Elevated, 75, 60),
            1
        );
        assert_eq!(recommended_frontier_slots(PacingStatus::Capped, 100, 90), 1);

        let (gov, sink) = make_governor(None);
        gov.update_usage(100, 1000, 200, 5000, 500, 20000, PacingStatus::Under);
        assert_eq!(gov.snapshot().frontier_slots_max, 3);
        gov.update_usage(800, 1000, 4000, 5000, 15000, 20000, PacingStatus::Elevated);
        assert_eq!(gov.snapshot().frontier_slots_max, 1);

        let events = sink.events();
        assert!(events.iter().any(|e| matches!(
            e,
            CoreEvent::QuotaUpdated {
                frontier_slots_max: 3,
                ..
            }
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            CoreEvent::QuotaUpdated {
                frontier_slots_max: 1,
                ..
            }
        )));
    }

    #[tokio::test]
    async fn frontier_concurrency_cap_enforces_max_slots_and_releases_on_drop() {
        let (gov, _sink) = make_governor(None);
        gov.set_frontier_slots_max(2);

        let req = QuotaRequest {
            is_autonomous: true,
            allow_pay_per_token: false,
            local_eligible: false,
            has_local_transport: false,
        };
        let p1 = gov.acquire(req).await.unwrap();
        let p2 = gov.acquire(req).await.unwrap();
        assert_eq!(gov.snapshot().frontier_slots_active, 2);

        // Third acquire must block until a permit drops.
        let gov2 = gov.clone();
        let waiter = tokio::spawn(async move { gov2.acquire(req).await.unwrap() });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!waiter.is_finished(), "third frontier slot must wait");

        drop(p1);
        let p3 = tokio::time::timeout(Duration::from_millis(200), waiter)
            .await
            .expect("waiter woke after drop")
            .unwrap();
        assert!(p3.is_frontier());
        assert_eq!(gov.snapshot().frontier_slots_active, 2);

        drop(p2);
        drop(p3);
        assert_eq!(gov.snapshot().frontier_slots_active, 0);
    }

    #[tokio::test]
    async fn cooldown_429_sleeps_frontier_and_routes_local_immediately() {
        let (gov, _sink) = make_governor(None);
        let now = clock::now_millis();
        gov.record_frontier_response_at(
            429,
            &RateLimitMeta {
                retry_after_ms: Some(150),
                remaining_requests: Some(0),
                remaining_tokens: None,
                reset_at_ms: Some(now + 150),
            },
            now,
        );
        assert!(gov.frontier_pause_remaining_ms(now) >= 100);

        // Local-eligible executes immediately during cooldown.
        let start_local = tokio::time::Instant::now();
        let local_grant = gov
            .acquire(QuotaRequest {
                is_autonomous: true,
                allow_pay_per_token: false,
                local_eligible: true,
                has_local_transport: true,
            })
            .await
            .unwrap();
        assert!(local_grant.is_local());
        assert!(start_local.elapsed() < Duration::from_millis(80));

        // Frontier waits until reset timestamp.
        let start_frontier = tokio::time::Instant::now();
        let frontier_grant = gov
            .acquire(QuotaRequest {
                is_autonomous: true,
                allow_pay_per_token: false,
                local_eligible: false,
                has_local_transport: true,
            })
            .await
            .unwrap();
        assert!(frontier_grant.is_frontier());
        assert!(
            start_frontier.elapsed() >= Duration::from_millis(120),
            "frontier must sleep until 429 reset"
        );
    }

    #[test]
    fn exponential_backoff_fallback_when_429_has_no_headers() {
        let (gov, _sink) = make_governor(None);
        let t0 = 1_700_000_000_000u64;
        gov.record_frontier_response_at(429, &RateLimitMeta::default(), t0);
        assert_eq!(gov.frontier_pause_remaining_ms(t0), 1_000);
        gov.record_frontier_response_at(429, &RateLimitMeta::default(), t0);
        assert_eq!(gov.frontier_pause_remaining_ms(t0), 2_000);
        gov.record_frontier_response_at(200, &RateLimitMeta::default(), t0 + 5_000);
        assert_eq!(gov.state().consecutive_429s, 0);
        assert_eq!(gov.state().frontier_paused_until_ms, None);
    }

    #[test]
    fn persists_quota_state_atomically_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("quota-state.json");
        let (gov, _sink) = make_governor(Some(path.clone()));
        gov.set_billing_mode(BillingMode::CodingPlan);
        gov.set_local_slots_max(4);
        gov.update_usage(250, 1000, 1000, 5000, 2000, 20000, PacingStatus::Under);

        let (reloaded, _sink2) = make_governor(Some(path.clone()));
        let snap = reloaded.snapshot();
        assert_eq!(snap.billing_mode, BillingMode::CodingPlan);
        assert_eq!(snap.local_slots_max, 4);
        assert_eq!(snap.frontier_slots_max, 3);
        assert_eq!(snap.daily_pct, 25);
        assert_eq!(snap.weekly_pct, 20);
        assert_eq!(snap.monthly_pct, 10);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "quota-state.json must be 0600 on Unix");
        }
    }

    #[test]
    fn clamps_far_future_persisted_pause_and_response_timestamps_to_max_pause_ms() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("quota-state.json");
        let now = clock::now_millis();
        let tampered = QuotaState {
            frontier_paused_until_ms: Some(u64::MAX),
            ..QuotaState::default()
        };
        write_atomic_0600(&path, &serde_json::to_vec(&tampered).unwrap()).unwrap();

        let (reloaded, _sink) = make_governor(Some(path));
        let loaded_until = reloaded.snapshot().frontier_paused_until_ms.unwrap();
        assert!(
            loaded_until <= clock::now_millis().saturating_add(MAX_PAUSE_MS),
            "startup must clamp far-future frontier_paused_until_ms to MAX_PAUSE_MS"
        );

        let (gov, _sink2) = make_governor(None);
        gov.record_frontier_response_at(
            429,
            &RateLimitMeta {
                retry_after_ms: Some(u64::MAX),
                remaining_requests: Some(0),
                remaining_tokens: None,
                reset_at_ms: Some(u64::MAX),
            },
            now,
        );
        assert_eq!(gov.frontier_pause_remaining_ms(now), MAX_PAUSE_MS);
    }
}
