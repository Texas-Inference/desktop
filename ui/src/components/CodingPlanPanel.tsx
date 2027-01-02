import { Check, Flame, Gauge, Play, RefreshCw, Sparkles, TrendingUp } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import type { CoreClient } from "../core/client";
import type { AccountPlanSnapshot } from "../core/types.gen";
import {
  calculateCodingPlan,
  DEFAULT_CODING_PLAN_INPUT,
  formatTokens,
  type BatchTaskSuggestion,
  type CodingPlanInput,
  type PacingStatus,
  type WindowMetrics,
} from "../lib/codingPlan";
import {
  buildPlanCreditsDisplayModel,
  formatPlanCredits,
  formatPlanMonthlyPrice,
} from "../lib/planCredits";
import { useAccountPlan } from "../stores/accountPlan";
import { useQuota } from "../stores/quota";

export interface CodingPlanPanelProps {
  client?: CoreClient;
  accountPlan?: AccountPlanSnapshot | null;
  input?: CodingPlanInput;
  /** Optional handler when the user launches a suggested batch task. */
  onRunBatchTask?(task: BatchTaskSuggestion): void | Promise<void>;
}

const WINDOW_LABELS: Record<WindowMetrics["kind"], string> = {
  daily: "Daily",
  weekly: "Weekly",
  monthly: "Monthly",
};

const PACING_META: Record<PacingStatus, { label: string; badge: string; bar: string }> = {
  under: {
    label: "Under-paced",
    badge: "bg-amber-soft text-amber",
    bar: "bg-amber-line",
  },
  on_track: {
    label: "On track",
    badge: "bg-ok-soft text-ok",
    bar: "bg-accent",
  },
  elevated: {
    label: "Elevated",
    badge: "bg-amber-soft text-amber",
    bar: "bg-amber-line",
  },
  capped: {
    label: "Capped",
    badge: "bg-bad-soft text-bad",
    bar: "bg-bad",
  },
};

function WindowMeterCard({ metrics }: { metrics: WindowMetrics }) {
  const label = WINDOW_LABELS[metrics.kind];
  const style = PACING_META[metrics.pacing];
  const barWidth = Math.min(100, Math.max(metrics.utilizationPct, metrics.used > 0n ? 2 : 0));
  const projectedDisplay = Math.min(999, metrics.projectedPct);
  const dayWord = metrics.daysLeft === 1 ? "day" : "days";

  return (
    <section
      aria-label={`${label} utilization`}
      className="rounded-xl border border-line bg-surface p-3.5"
    >
      <div className="mb-2 flex items-center justify-between gap-2">
        <span className="text-[12.5px] font-semibold text-ink">{label}</span>
        <span className={`rounded-full px-2 py-0.5 text-[10.5px] font-semibold ${style.badge}`}>
          {style.label}
        </span>
      </div>

      <div className="mb-1.5 flex items-baseline justify-between gap-2 tabular-nums">
        <span className="text-[20px] font-semibold tracking-[-0.02em] text-ink">
          {metrics.utilizationPct}%
        </span>
        <span className="text-[11.5px] text-ink-3">
          {formatTokens(metrics.used)} / {formatTokens(metrics.limit)}
        </span>
      </div>

      <div
        role="meter"
        aria-label={`${label} coding-plan utilization`}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={Math.min(100, metrics.utilizationPct)}
        className="relative h-2 w-full overflow-hidden rounded-full bg-raised"
      >
        <span
          className={`absolute inset-y-0 left-0 rounded-full transition-all ${style.bar}`}
          style={{ width: `${barWidth}%` }}
        />
      </div>

      <dl className="mt-2.5 grid grid-cols-2 gap-2 border-t border-line pt-2 text-[11.5px] tabular-nums">
        <div>
          <dt className="text-ink-3">Projected</dt>
          <dd className="font-medium text-ink">{projectedDisplay}%</dd>
        </div>
        <div className="text-right">
          <dt className="text-ink-3">Reset in</dt>
          <dd className="font-medium text-ink">
            {metrics.daysLeft} {dayWord}
          </dd>
        </div>
      </dl>
    </section>
  );
}

function safeNum(value: number): number {
  return Number.isFinite(value) ? value : 0;
}

/**
 * Displays authenticated brand plans and plan-credit allowances (AB-279 / AB-320)
 * plus local coding-plan utilization meters and end-of-cycle batch task nudges.
 */
export function CodingPlanPanel({
  client,
  accountPlan: accountPlanProp,
  input,
  onRunBatchTask,
}: CodingPlanPanelProps) {
  const effectiveInput = input ?? DEFAULT_CODING_PLAN_INPUT;
  const summary = useMemo(() => calculateCodingPlan(effectiveInput), [effectiveInput]);
  const liveQuota = useQuota((s) => s.live);
  const storeSnapshot = useAccountPlan((s) => s.snapshot);
  const storeLoading = useAccountPlan((s) => s.loading);
  const storeError = useAccountPlan((s) => s.error);
  const refreshAccountPlan = useAccountPlan((s) => s.refresh);
  const clearAccountPlan = useAccountPlan((s) => s.clear);
  const [nowMs, setNowMs] = useState<number>(() => Date.now());

  const effectiveAccountPlan = accountPlanProp !== undefined ? accountPlanProp : storeSnapshot;
  const planDisplay = useMemo(
    () => (effectiveAccountPlan ? buildPlanCreditsDisplayModel(effectiveAccountPlan) : null),
    [effectiveAccountPlan],
  );
  const pacingHeading =
    planDisplay && input === undefined ? `${planDisplay.brandLabel} Coding Plan` : summary.planName;

  useEffect(() => {
    if (!client || accountPlanProp !== undefined) return;
    let cancelled = false;
    void client
      .appStatus()
      .then((status) => {
        if (cancelled) return;
        if (status.apiKeySet && !status.localEndpoint) {
          void refreshAccountPlan(client);
        } else {
          clearAccountPlan();
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [client, accountPlanProp, refreshAccountPlan, clearAccountPlan]);

  const pausedUntilMs =
    liveQuota &&
    typeof liveQuota.frontierPausedUntilMs === "number" &&
    Number.isFinite(liveQuota.frontierPausedUntilMs)
      ? liveQuota.frontierPausedUntilMs
      : null;

  useEffect(() => {
    if (pausedUntilMs === null) return;
    const delayMs = Math.max(0, Math.min(pausedUntilMs - Date.now(), 2_147_483_647));
    const timer = setTimeout(() => setNowMs(Date.now()), delayMs);
    return () => clearTimeout(timer);
  }, [pausedUntilMs]);

  const isCooldownActive = pausedUntilMs !== null && pausedUntilMs > nowMs;

  return (
    <div className="space-y-5" data-testid="coding-plan-panel">
      {planDisplay && effectiveAccountPlan && (
        <section
          aria-label="Account plan and plan credits"
          data-testid="account-plan-section"
          data-brand={planDisplay.brand}
          className="space-y-4 rounded-xl border border-line bg-surface p-4"
        >
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div>
              <div className="flex flex-wrap items-center gap-2">
                <span
                  data-testid="brand-plan-badge"
                  className="rounded-full bg-accent-soft px-2.5 py-0.5 text-[11px] font-semibold text-accent"
                >
                  {planDisplay.brandLabel}
                </span>
                <h3 className="text-[15px] font-semibold text-ink">
                  {planDisplay.activePlanName ?? "No active coding plan"}
                </h3>
                {planDisplay.activePlanStatus && (
                  <span className="rounded-full bg-ok-soft px-2 py-0.5 text-[10.5px] font-semibold text-ok">
                    {planDisplay.activePlanStatus}
                  </span>
                )}
              </div>
              <p className="mt-1 text-[12px] text-ink-3">
                {effectiveAccountPlan.organization.name} · Usage is metered strictly in plan
                credits.
              </p>
            </div>
            {client && accountPlanProp === undefined && (
              <button
                type="button"
                disabled={storeLoading}
                onClick={() => void refreshAccountPlan(client)}
                className="inline-flex items-center gap-1.5 rounded-lg border border-line-strong bg-canvas px-2.5 py-1 text-[12px] font-medium text-ink hover:border-ink-3 disabled:opacity-50"
              >
                <RefreshCw size={12} className={storeLoading ? "animate-spin" : ""} />
                Refresh
              </button>
            )}
          </div>

          {planDisplay.weeklyRemainingText && planDisplay.weeklyLimitText && (
            <div
              data-testid="plan-credits-balance"
              className="rounded-lg border border-line bg-canvas p-3.5 tabular-nums"
            >
              <div className="flex flex-wrap items-baseline justify-between gap-2">
                <div>
                  <p className="text-[11px] font-medium text-ink-3">Weekly allowance remaining</p>
                  <p className="text-[19px] font-semibold tracking-[-0.02em] text-ink">
                    {planDisplay.weeklyRemainingText}
                  </p>
                </div>
                <div className="text-right text-[11.5px] text-ink-3">
                  <p>
                    {planDisplay.weeklyUsedText} used of {planDisplay.weeklyLimitText}
                  </p>
                  <p>
                    {planDisplay.dailyWindowPresent && planDisplay.dailyRemainingText
                      ? `Daily remaining: ${planDisplay.dailyRemainingText}`
                      : "No daily limit (weekly, RPM, and concurrency caps apply)"}
                  </p>
                </div>
              </div>
              <div
                role="meter"
                aria-label="Weekly plan credits used"
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={planDisplay.weeklyUtilizationPct}
                className="relative mt-2.5 h-2 w-full overflow-hidden rounded-full bg-raised"
              >
                <span
                  className={`absolute inset-y-0 left-0 rounded-full ${planDisplay.weeklySpent ? "bg-bad" : "bg-accent"}`}
                  style={{ width: `${Math.min(100, planDisplay.weeklyUtilizationPct)}%` }}
                />
              </div>
              {(planDisplay.activePlanRpm !== null ||
                planDisplay.activePlanKeyRpm !== null ||
                planDisplay.activePlanConcurrencyCap !== null) && (
                <div className="mt-2.5 flex flex-wrap gap-3 text-[11.5px] text-ink-2">
                  {planDisplay.activePlanRpm !== null && (
                    <span>Org RPM: {planDisplay.activePlanRpm}</span>
                  )}
                  {planDisplay.activePlanKeyRpm !== null && (
                    <span>Key RPM: {planDisplay.activePlanKeyRpm}</span>
                  )}
                  {planDisplay.activePlanConcurrencyCap !== null && (
                    <span>Concurrency: {planDisplay.activePlanConcurrencyCap}</span>
                  )}
                </div>
              )}
            </div>
          )}

          {planDisplay.plans.length > 0 && (
            <div>
              <p className="label-caps mb-2">{planDisplay.brandLabel} plans</p>
              <ul
                data-testid="brand-plans-list"
                className="grid grid-cols-1 gap-2.5 sm:grid-cols-2"
              >
                {planDisplay.plans.map((plan) => {
                  const priceLabel = formatPlanMonthlyPrice(plan.priceMonthlyUsd);
                  return (
                    <li
                      key={plan.slug}
                      data-testid={`brand-plan-card-${plan.slug}`}
                      data-plan-brand={plan.brand}
                      className={`rounded-lg border p-3 ${
                        plan.isCurrent ? "border-accent bg-accent-soft/30" : "border-line bg-canvas"
                      }`}
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="text-[13px] font-semibold text-ink">{plan.name}</span>
                        <div className="flex items-center gap-1.5">
                          {plan.isCurrent && (
                            <span className="inline-flex items-center gap-1 rounded-full bg-ok-soft px-2 py-0.5 text-[10.5px] font-semibold text-ok">
                              <Check size={10} />
                              Current
                            </span>
                          )}
                          {priceLabel && (
                            <span className="text-[12px] font-semibold text-ink tabular-nums">
                              {priceLabel}
                            </span>
                          )}
                        </div>
                      </div>
                      {plan.description && (
                        <p className="mt-1 text-[11.5px] text-ink-3">{plan.description}</p>
                      )}
                      <div className="mt-2 space-y-0.5 text-[11.5px] text-ink-2 tabular-nums">
                        {plan.weeklyAllowanceCredits && (
                          <p>Weekly: {formatPlanCredits(plan.weeklyAllowanceCredits)}</p>
                        )}
                        {plan.monthlyAllowanceCredits && (
                          <p>Monthly: {formatPlanCredits(plan.monthlyAllowanceCredits)}</p>
                        )}
                        <p className="text-ink-3">
                          {plan.rpm !== null ? `${plan.rpm} RPM` : "Standard RPM"}
                          {plan.concurrencyCap !== null
                            ? ` · ${plan.concurrencyCap} concurrent`
                            : ""}
                        </p>
                      </div>
                    </li>
                  );
                })}
              </ul>
            </div>
          )}
        </section>
      )}

      {client && !planDisplay && storeError && accountPlanProp === undefined && (
        <p
          role="status"
          className="rounded-lg border border-line bg-sunken/70 px-3.5 py-2.5 text-[12px] text-ink-2"
        >
          {storeError}
        </p>
      )}

      <header className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <div className="flex items-center gap-2">
            <Gauge size={16} className="text-accent" />
            <h2 className="text-[17px] font-semibold tracking-[-0.015em]">{pacingHeading}</h2>
          </div>
          <p className="mt-1 text-[12.5px] leading-relaxed text-ink-2">
            Integer BigInt pacing across daily, weekly, and monthly windows.
          </p>
        </div>
        <div className="flex items-center gap-2 rounded-lg border border-line bg-surface px-3 py-1.5 text-[12px] tabular-nums">
          <Flame size={13} className="text-accent" />
          <span className="text-ink-3">Burn rate</span>
          <span className="font-semibold text-ink">
            {formatTokens(summary.monthly.burnRatePerDay)}/day
          </span>
        </div>
      </header>

      {liveQuota && (
        <section
          aria-label="Live quota governor"
          data-testid="live-quota-governor"
          className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-line bg-surface px-4 py-2.5 text-[12px] tabular-nums"
        >
          <div className="flex flex-wrap items-center gap-3">
            <span className="rounded-full bg-raised px-2 py-0.5 text-[10.5px] font-semibold text-ink">
              {liveQuota.billingMode === "coding_plan" ? "Coding Plan" : "Pay-per-token"}
            </span>
            <span className="text-ink-2">
              Frontier slots:{" "}
              <strong className="font-semibold text-ink">
                {safeNum(liveQuota.frontierSlotsActive)}/{safeNum(liveQuota.frontierSlotsMax)}
              </strong>
            </span>
            <span className="text-ink-2">
              Local overflow:{" "}
              <strong className="font-semibold text-ink">
                {safeNum(liveQuota.localSlotsActive)}/{safeNum(liveQuota.localSlotsMax)}
              </strong>
            </span>
          </div>
          <div className="flex flex-wrap items-center gap-2.5">
            {isCooldownActive && (
              <span className="rounded-full bg-amber-soft px-2 py-0.5 text-[10.5px] font-semibold text-amber">
                429 cooldown active
              </span>
            )}
            <span className="text-ink-3">
              Live burn: {safeNum(liveQuota.dailyPct)}% day / {safeNum(liveQuota.weeklyPct)}% wk /{" "}
              {safeNum(liveQuota.monthlyPct)}% mo
            </span>
          </div>
        </section>
      )}

      <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
        <WindowMeterCard metrics={summary.daily} />
        <WindowMeterCard metrics={summary.weekly} />
        <WindowMeterCard metrics={summary.monthly} />
      </div>

      <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-line bg-sunken/70 px-4 py-3 text-[12px] tabular-nums">
        <div className="flex items-center gap-2 text-ink-2">
          <TrendingUp size={14} className="text-accent" />
          <span>
            Monthly end-of-cycle projection:{" "}
            <strong className="font-semibold text-ink">{summary.monthly.projectedPct}%</strong>
          </span>
        </div>
        <span className="text-ink-3">
          {formatTokens(summary.monthly.remaining)} tokens left before reset
        </span>
      </div>

      {summary.nudge.active && (
        <section
          role="status"
          aria-label="Under-utilization reset nudge"
          className="rounded-xl border border-amber-line bg-amber-soft p-4"
        >
          <div className="flex items-start gap-2.5">
            <Sparkles size={16} className="mt-0.5 shrink-0 text-amber" />
            <div className="min-w-0 flex-1">
              <p className="text-[13px] font-semibold text-ink">
                Use your remaining allowance before reset
              </p>
              <p className="mt-0.5 text-[12.5px] leading-relaxed text-ink-2">
                {summary.nudge.reason}
              </p>
            </div>
          </div>

          {summary.nudge.suggestedTasks.length > 0 && (
            <div className="mt-3.5">
              <p className="label-caps mb-2">Suggested batch tasks</p>
              <ul className="divide-y divide-line rounded-lg border border-line bg-surface">
                {summary.nudge.suggestedTasks.map((task) => (
                  <li key={task.id} className="flex items-start gap-3 px-3.5 py-2.5">
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-2">
                        <span className="text-[12.5px] font-medium text-ink">{task.title}</span>
                        <span className="rounded bg-raised px-1.5 py-0.5 font-mono text-[10.5px] text-ink-3 tabular-nums">
                          ~{formatTokens(task.estimatedTokens)}
                        </span>
                      </div>
                      <p className="mt-0.5 text-[12px] text-ink-3">{task.description}</p>
                    </div>
                    <button
                      type="button"
                      disabled={!onRunBatchTask}
                      onClick={() => void onRunBatchTask?.(task)}
                      className="inline-flex shrink-0 items-center gap-1 rounded-md bg-ink px-2.5 py-1 text-[11.5px] font-medium text-canvas hover:opacity-90 disabled:opacity-40"
                    >
                      <Play size={11} />
                      Do it
                    </button>
                  </li>
                ))}
              </ul>
            </div>
          )}
        </section>
      )}
    </div>
  );
}
