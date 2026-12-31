import { CheckCircle2, Circle, Cpu, HardDrive, Timer } from "lucide-react";
import { useMemo, useRef, type KeyboardEvent, type ReactNode } from "react";
import {
  CI_VCPU_TIERS,
  computeCiMonthlySpend,
  DEFAULT_CI_PROJECT_CONFIG,
  estimateBuildTime,
  formatDurationMs,
  TI_CI_PLAN_ALLOWANCES,
  TI_CI_PRICING,
  type CiVcpuTier,
} from "../lib/ciRunner";
import { useCiRunner } from "../stores/ciRunner";
import { Toggle } from "./ui";

export interface CiRunnerPanelProps {
  projectId: string;
  projectName?: string;
  projectRoot?: string;
  picker?: ReactNode;
}

const TIER_HINTS: Record<CiVcpuTier, string> = {
  2: "Light checks and lint",
  4: "Balanced builds and tests",
  8: "Fast parallel test suites",
  16: "Heavy monorepo compiles",
};

function formatUsdRate(value: number): string {
  return `$${value.toFixed(2)}`;
}

/**
 * Settings -> CI Runner controls for Texas Inference CI (ti-ci).
 * Manages per-workspace enablement with a 2-step workflow/push checklist,
 * vCPU tier selection, TI Connect Coding Plan CI allowances and monthly spend bar,
 * ephemeral vs opt-in warm NVMe cache storage, and Amdahl-bounded build time projections.
 */
export function CiRunnerPanel({ projectId, projectName, projectRoot, picker }: CiRunnerPanelProps) {
  const workspaceKey = projectRoot || projectId;
  const workspace = useCiRunner((s) => (workspaceKey ? s.workspaces[workspaceKey] : undefined));
  const setEnabled = useCiRunner((s) => s.setEnabled);
  const setVcpuTier = useCiRunner((s) => s.setVcpuTier);
  const setWarmCacheEnabled = useCiRunner((s) => s.setWarmCacheEnabled);
  const setWorkflowUpdated = useCiRunner((s) => s.setWorkflowUpdated);
  const setRunnerSynced = useCiRunner((s) => s.setRunnerSynced);
  const setPlanTier = useCiRunner((s) => s.setPlanTier);
  const radioRefs = useRef<Array<HTMLButtonElement | null>>([]);

  const config = workspace?.config ?? DEFAULT_CI_PROJECT_CONFIG;
  const history = useMemo(() => workspace?.history ?? [], [workspace?.history]);
  const hasWorkspace = Boolean(workspaceKey);
  const workflowUpdated = workspace?.workflowUpdated ?? false;
  const runnerSynced = workspace?.runnerSynced ?? false;
  const activePlanTier = workspace?.planTier ?? "pro";
  const activePlan =
    TI_CI_PLAN_ALLOWANCES.find((p) => p.id === activePlanTier) ?? TI_CI_PLAN_ALLOWANCES[1];
  const usedVcpuMin = workspace?.usedVcpuMin ?? 0;
  const spend = useMemo(
    () => (activePlan ? computeCiMonthlySpend(usedVcpuMin, activePlan) : null),
    [usedVcpuMin, activePlan],
  );

  const estimate = useMemo(
    () => estimateBuildTime(history, config.vcpuTier),
    [history, config.vcpuTier],
  );

  const tierEstimates = useMemo(() => {
    if (history.length === 0) return null;
    const rows = CI_VCPU_TIERS.map((tier) => {
      const est = estimateBuildTime(history, tier);
      return est ? { tier, estimate: est } : null;
    }).filter(
      (row): row is { tier: CiVcpuTier; estimate: NonNullable<typeof estimate> } => row !== null,
    );
    return rows.length > 0 ? rows : null;
  }, [history]);

  const handleTierKeyDown = (index: number, e: KeyboardEvent<HTMLButtonElement>) => {
    if (!hasWorkspace) return;
    let nextIndex: number | null = null;
    if (e.key === "ArrowRight" || e.key === "ArrowDown") {
      nextIndex = (index + 1) % CI_VCPU_TIERS.length;
    } else if (e.key === "ArrowLeft" || e.key === "ArrowUp") {
      nextIndex = (index - 1 + CI_VCPU_TIERS.length) % CI_VCPU_TIERS.length;
    }
    if (nextIndex === null) return;
    e.preventDefault();
    const nextTier = CI_VCPU_TIERS[nextIndex];
    if (nextTier !== undefined) {
      setVcpuTier(workspaceKey, nextTier);
      radioRefs.current[nextIndex]?.focus();
    }
  };

  return (
    <div className="space-y-5" data-testid="ci-runner-panel">
      <header className="space-y-1">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2">
            <Cpu size={16} className="text-accent" />
            <h2 className="text-[17px] font-semibold tracking-[-0.015em]">CI Runner</h2>
          </div>
          {picker}
        </div>
        <p className="max-w-[600px] text-[12.5px] leading-relaxed text-ink-2">
          Configure Texas Inference CI (ti-ci) for the active repository. Settings and local run
          history stay scoped to each workspace folder.
        </p>
        {hasWorkspace && (
          <p className="pt-1 font-mono text-[11px] text-ink-3">
            {projectName ? `${projectName}: ` : ""}
            {projectRoot || projectId}
          </p>
        )}
      </header>

      {!hasWorkspace && (
        <p className="rounded-xl border border-dashed border-line-strong px-4 py-4 text-[12.5px] text-ink-3">
          Open a project workspace to configure Texas Inference CI (ti-ci).
        </p>
      )}

      {/* Enable TI CI + explicit 2-step status checklist */}
      <section
        aria-label="Texas Inference CI enablement"
        className="rounded-xl border border-line bg-surface px-4 py-3.5"
      >
        <div className="flex items-start justify-between gap-6">
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-2">
              <p className="text-[13px] font-medium text-ink">Enable Texas Inference CI (ti-ci)</p>
              <span
                className={`rounded-full px-2 py-0.5 text-[10.5px] font-semibold ${
                  config.enabled ? "bg-ok-soft text-ok" : "bg-raised text-ink-3"
                }`}
              >
                {config.enabled ? "Enabled" : "Disabled"}
              </span>
            </div>
            <p className="mt-0.5 text-[12px] leading-relaxed text-ink-3">
              Run repository builds and test suites on Texas Inference CI runners for this project.
            </p>
          </div>
          <div className="shrink-0 pt-0.5">
            <Toggle
              label="Enable Texas Inference CI (ti-ci)"
              on={config.enabled}
              disabled={!hasWorkspace}
              onChange={(on) => setEnabled(workspaceKey, on)}
            />
          </div>
        </div>

        <ol
          aria-label="TI CI setup checklist"
          className="mt-3 space-y-2 border-t border-line pt-3 text-[12px]"
        >
          <li className="flex items-center justify-between gap-3 rounded-lg bg-sunken/60 px-3 py-2">
            <div className="flex min-w-0 items-center gap-2">
              {config.enabled && workflowUpdated ? (
                <CheckCircle2 size={14} className="shrink-0 text-ok" />
              ) : (
                <Circle size={14} className="shrink-0 text-ink-3" />
              )}
              <span className="text-ink">
                <strong>Step 1:</strong> Local{" "}
                <code className="font-mono text-[11px]">.github/workflows</code> updated (
                <code className="font-mono text-[11px]">runs-on: ti-ci</code>)
              </span>
            </div>
            <button
              type="button"
              disabled={!hasWorkspace || !config.enabled}
              onClick={() => setWorkflowUpdated(workspaceKey, !workflowUpdated)}
              className={`shrink-0 rounded-full px-2 py-0.5 text-[10.5px] font-semibold transition disabled:opacity-50 ${
                config.enabled && workflowUpdated
                  ? "bg-ok-soft text-ok"
                  : "bg-raised text-ink-3 hover:text-ink"
              }`}
            >
              {config.enabled && workflowUpdated ? "Updated" : "Pending"}
            </button>
          </li>
          <li className="flex items-center justify-between gap-3 rounded-lg bg-sunken/60 px-3 py-2">
            <div className="flex min-w-0 items-center gap-2">
              {config.enabled && runnerSynced ? (
                <CheckCircle2 size={14} className="shrink-0 text-ok" />
              ) : (
                <Circle size={14} className="shrink-0 text-ink-3" />
              )}
              <span className="text-ink">
                <strong>Step 2:</strong> GitHub push &amp; runner sync status
              </span>
            </div>
            <button
              type="button"
              disabled={!hasWorkspace || !config.enabled}
              onClick={() => setRunnerSynced(workspaceKey, !runnerSynced)}
              className={`shrink-0 rounded-full px-2 py-0.5 text-[10.5px] font-semibold transition disabled:opacity-50 ${
                config.enabled && runnerSynced
                  ? "bg-ok-soft text-ok"
                  : config.enabled && workflowUpdated
                    ? "bg-amber-soft text-amber"
                    : "bg-raised text-ink-3"
              }`}
            >
              {config.enabled && runnerSynced
                ? "Synced"
                : config.enabled && workflowUpdated
                  ? "Push to sync"
                  : "Pending"}
            </button>
          </li>
        </ol>
      </section>

      {/* vCPU tier selector + TI Connect Coding Plan allowances + Monthly spend bar */}
      <section aria-label="vCPU tier and Coding Plan CI allowances" className="space-y-3">
        <div className="flex items-baseline justify-between gap-2">
          <h3 className="text-[13px] font-semibold text-ink">vCPU tier</h3>
          <span className="text-[11.5px] text-ink-3">Billed per vCPU-minute</span>
        </div>

        <div
          role="radiogroup"
          aria-label="vCPU tier"
          className="grid grid-cols-2 gap-2.5 sm:grid-cols-4"
        >
          {CI_VCPU_TIERS.map((tier, index) => {
            const selected = config.vcpuTier === tier;
            return (
              <button
                key={tier}
                ref={(el) => {
                  radioRefs.current[index] = el;
                }}
                type="button"
                role="radio"
                aria-checked={selected}
                tabIndex={selected ? 0 : -1}
                disabled={!hasWorkspace}
                onClick={() => setVcpuTier(workspaceKey, tier)}
                onKeyDown={(e) => handleTierKeyDown(index, e)}
                className={`flex flex-col items-start rounded-xl border px-3.5 py-3 text-left transition disabled:opacity-50 ${
                  selected
                    ? "border-accent bg-surface shadow-[0_0_0_1px_var(--accent)]"
                    : "border-line bg-surface/60 hover:border-line-strong hover:bg-surface"
                }`}
              >
                <span className="text-[14px] font-semibold text-ink tabular-nums">
                  {tier} vCPUs
                </span>
                <span className="mt-1 text-[11px] leading-snug text-ink-3">{TIER_HINTS[tier]}</span>
              </button>
            );
          })}
        </div>

        <div
          aria-label="TI Connect Coding Plan CI allowances"
          className="grid grid-cols-1 gap-2 rounded-xl border border-line bg-sunken/50 p-3 text-[12px] sm:grid-cols-3"
        >
          {TI_CI_PLAN_ALLOWANCES.map((plan) => {
            const selected = plan.id === activePlanTier;
            return (
              <button
                key={plan.id}
                type="button"
                disabled={!hasWorkspace}
                onClick={() => setPlanTier(workspaceKey, plan.id)}
                className={`rounded-lg px-3 py-2 text-left transition disabled:opacity-60 ${
                  selected
                    ? "border border-accent/50 bg-surface shadow-[0_0_0_1px_var(--accent)]"
                    : "border border-transparent bg-surface hover:border-line-strong"
                }`}
              >
                <p className="text-[11px] font-medium text-ink-3">{plan.name}</p>
                <p className="mt-0.5 font-semibold text-ink tabular-nums">
                  {plan.includedVcpuMin.toLocaleString()} free vCPU-min
                </p>
                <p className="mt-0.5 text-[11px] text-ink-2 tabular-nums">
                  {formatUsdRate(plan.overageUsdPer1kVcpuMin)} / 1k overage
                </p>
              </button>
            );
          })}
        </div>

        {spend && activePlan && (
          <div
            data-testid="ci-monthly-spend-bar"
            className="rounded-xl border border-line bg-surface p-3.5"
          >
            <div className="flex flex-wrap items-baseline justify-between gap-2 text-[12px]">
              <span className="font-medium text-ink">
                Monthly CI Allowance &amp; Spend ({activePlan.name})
              </span>
              <span className="font-mono text-[11.5px] text-ink-2 tabular-nums">
                {spend.usedVcpuMin.toLocaleString()} / {spend.includedVcpuMin.toLocaleString()}{" "}
                vCPU-min · Overage: {formatUsdRate(spend.overageUsd)}
              </span>
            </div>
            <div
              role="meter"
              aria-label="Monthly CI allowance and spend"
              aria-valuemin={0}
              aria-valuemax={spend.includedVcpuMin}
              aria-valuenow={Math.min(spend.usedVcpuMin, spend.includedVcpuMin)}
              className="mt-2 h-2 w-full overflow-hidden rounded-full bg-raised"
            >
              <div
                className={`h-full rounded-full transition-all ${
                  spend.overageVcpuMin > 0 ? "bg-amber" : "bg-accent"
                }`}
                style={{ width: `${spend.pctOfIncluded}%` }}
              />
            </div>
            <p className="mt-1.5 text-[11px] text-ink-3 tabular-nums">
              {spend.overageVcpuMin > 0
                ? `${spend.overageVcpuMin.toLocaleString()} overage vCPU-min billed at ${formatUsdRate(activePlan.overageUsdPer1kVcpuMin)} / 1k.`
                : `${spend.remainingFreeVcpuMin.toLocaleString()} free vCPU-min remaining this month.`}
            </p>
          </div>
        )}
      </section>

      {/* Storage: ephemeral default + optional opt-in warm NVMe cache */}
      <section
        aria-label="Runner storage and cache"
        className="rounded-xl border border-line bg-surface p-4"
      >
        <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <HardDrive size={14} className="text-ink-2" />
            <h3 className="text-[13px] font-semibold text-ink">Runner storage</h3>
          </div>
          <span
            className={`rounded-full px-2 py-0.5 text-[10.5px] font-semibold ${
              config.warmCacheEnabled ? "bg-ok-soft text-ok" : "bg-raised text-ink-2"
            }`}
          >
            {config.warmCacheEnabled
              ? `Warm NVMe (${formatUsdRate(TI_CI_PRICING.warmCacheUsdPerGbMonth)}/GB-mo)`
              : "Ephemeral ($0 extra)"}
          </span>
        </div>

        <p className="text-[12px] leading-relaxed text-ink-2">
          Ephemeral storage is the default ($0 extra, purged after every run).
        </p>

        <div className="mt-3 flex items-start justify-between gap-6 border-t border-line pt-3">
          <div className="min-w-0 flex-1">
            <p className="text-[13px] font-medium text-ink">Warm NVMe cache</p>
            <p className="mt-0.5 text-[12px] leading-relaxed text-ink-3">
              Optional opt-in build cache at {formatUsdRate(TI_CI_PRICING.warmCacheUsdPerGbMonth)}
              /GB-mo with post-quantum encryption at rest.
            </p>
          </div>
          <div className="shrink-0 pt-0.5">
            <Toggle
              label="Warm NVMe cache"
              on={config.warmCacheEnabled}
              disabled={!hasWorkspace}
              onChange={(on) => setWarmCacheEnabled(workspaceKey, on)}
            />
          </div>
        </div>
      </section>

      {/* Projected build time estimator */}
      <section
        aria-label="Projected build time"
        data-testid="ci-runner-estimator"
        className="rounded-xl border border-line bg-surface p-4"
      >
        <div className="mb-3 flex items-center gap-2">
          <Timer size={14} className="text-accent" />
          <h3 className="text-[13px] font-semibold text-ink">Projected build time</h3>
        </div>

        {!estimate ? (
          <div className="rounded-lg border border-dashed border-line-strong px-4 py-5 text-center">
            <p className="text-[12.5px] font-medium text-ink">No local run history yet</p>
            <p className="mt-1 text-[11.5px] leading-relaxed text-ink-3">
              Local build and test durations for this workspace will appear here to project wall
              time across 2, 4, 8, and 16 vCPUs.
            </p>
          </div>
        ) : (
          <div className="space-y-3">
            <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-3">
              <div className="rounded-lg border border-line bg-sunken/50 px-3.5 py-2.5">
                <p className="text-[11px] text-ink-3">Projected ({config.vcpuTier} vCPUs)</p>
                <p
                  data-testid="projected-wall-time"
                  className="mt-0.5 text-[18px] font-semibold tracking-[-0.02em] text-ink tabular-nums"
                >
                  {formatDurationMs(estimate.projectedMs)}
                </p>
              </div>

              <div className="rounded-lg border border-line bg-sunken/50 px-3.5 py-2.5">
                <p className="text-[11px] text-ink-3">Saved vs GitHub ubuntu-latest</p>
                <p
                  data-testid="time-saved-vs-github"
                  className="mt-0.5 text-[18px] font-semibold tracking-[-0.02em] text-ok tabular-nums"
                >
                  {formatDurationMs(estimate.timeSavedMs)}
                </p>
              </div>

              <div className="rounded-lg border border-line bg-sunken/50 px-3.5 py-2.5">
                <p className="text-[11px] text-ink-3">
                  Local median ({estimate.sampleCount} {estimate.sampleCount === 1 ? "run" : "runs"}
                  )
                </p>
                <p className="mt-0.5 text-[18px] font-semibold tracking-[-0.02em] text-ink tabular-nums">
                  {formatDurationMs(estimate.baselineMs)}
                </p>
              </div>
            </div>

            {tierEstimates && (
              <div className="grid grid-cols-2 gap-2 border-t border-line pt-3 text-[11.5px] tabular-nums sm:grid-cols-4">
                {tierEstimates.map(({ tier, estimate: tierEst }) => {
                  const active = tier === config.vcpuTier;
                  return (
                    <div
                      key={tier}
                      className={`rounded-lg px-2.5 py-1.5 ${
                        active ? "bg-raised font-medium text-ink" : "text-ink-3"
                      }`}
                    >
                      <span>{tier} vCPUs: </span>
                      <span className="text-ink">{formatDurationMs(tierEst.projectedMs)}</span>
                    </div>
                  );
                })}
              </div>
            )}

            <p className="text-[11px] leading-relaxed text-ink-3">
              Baseline compared with GitHub ubuntu-latest (
              {formatDurationMs(estimate.githubUbuntuLatestMs)},{" "}
              {Number.isFinite(estimate.speedupVsGithub)
                ? estimate.speedupVsGithub.toFixed(1)
                : "1.0"}
              x faster on {config.vcpuTier} vCPUs).
            </p>
          </div>
        )}
      </section>
    </div>
  );
}
