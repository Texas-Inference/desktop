import { Flame, Gauge, Play, Sparkles, TrendingUp } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import {
  calculateCodingPlan,
  DEFAULT_CODING_PLAN_INPUT,
  formatTokens,
  type BatchTaskSuggestion,
  type CodingPlanInput,
  type PacingStatus,
  type WindowMetrics,
} from "../lib/codingPlan";
import { useQuota } from "../stores/quota";

export interface CodingPlanPanelProps {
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
 * Displays daily, weekly, and monthly coding-plan utilization meters, burn-rate
 * projections, and an end-of-cycle under-utilization nudge with batch tasks.
 */
export function CodingPlanPanel({
  input = DEFAULT_CODING_PLAN_INPUT,
  onRunBatchTask,
}: CodingPlanPanelProps) {
  const summary = useMemo(() => calculateCodingPlan(input), [input]);
  const liveQuota = useQuota((s) => s.live);
  const [nowMs, setNowMs] = useState<number>(() => Date.now());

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
      <header className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <div className="flex items-center gap-2">
            <Gauge size={16} className="text-accent" />
            <h2 className="text-[17px] font-semibold tracking-[-0.015em]">{summary.planName}</h2>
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
