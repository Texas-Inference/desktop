import { Gauge } from "lucide-react";
import type { AccountPlanSnapshot } from "../core/types.gen";
import { buildPlanCreditsDisplayModel } from "../lib/planCredits";

export interface PlanCreditsBadgeProps {
  snapshot: AccountPlanSnapshot | null;
  onClick?(): void;
}

/**
 * Compact Project Chat header pill showing the authenticated brand, active plan,
 * and remaining allowance strictly in plan credits (never cents).
 */
export function PlanCreditsBadge({ snapshot, onClick }: PlanCreditsBadgeProps) {
  if (!snapshot) return null;
  const model = buildPlanCreditsDisplayModel(snapshot);
  if (!model) return null;

  const creditText = model.weeklySpent
    ? "Allowance used"
    : model.weeklyCompactRemainingText
      ? `${model.weeklyCompactRemainingText} left`
      : model.activePlanName
        ? "Plan active"
        : `${model.plans.length} plans`;

  const title = model.weeklyRemainingText
    ? `${model.brandLabel}${model.activePlanName ? ` · ${model.activePlanName}` : ""}: ${model.weeklyRemainingText} remaining this week`
    : `${model.brandLabel}: View available plans and plan credits`;

  return (
    <button
      type="button"
      data-testid="plan-credits-badge"
      data-brand={model.brand}
      title={title}
      onClick={onClick}
      className={`inline-flex shrink-0 items-center gap-1.5 rounded-full border px-2.5 py-0.5 text-[11px] font-medium tabular-nums transition ${
        model.weeklySpent
          ? "border-bad/35 bg-bad-soft text-bad"
          : "border-line-strong bg-surface text-ink-2 hover:border-ink-3 hover:text-ink"
      }`}
    >
      <Gauge size={11} className="shrink-0 text-accent" />
      <span className="font-semibold text-ink">{model.brandLabel}</span>
      {model.activePlanName && <span className="text-ink-3">· {model.activePlanName}</span>}
      <span>· {creditText}</span>
    </button>
  );
}
