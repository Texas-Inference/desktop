import type { AccountCatalogPlan, AccountPlanSnapshot } from "../core/types.gen";

/**
 * Pure brand-plan filtering and plan-credits formatting helpers (AB-279 / AB-320).
 *
 * Security & product invariants:
 * - Each brand renders strictly its own coding plans (defense-in-depth on top of
 *   the platform server filter and Rust core parser).
 * - Usage and allowance are always displayed in whole plan credits, never cents.
 */

export const SUPPORTED_BRANDS = ["texas_inference", "arkadian"] as const;
export type SupportedBrand = (typeof SUPPORTED_BRANDS)[number];

export function isSupportedBrand(brand: string): brand is SupportedBrand {
  return brand === "texas_inference" || brand === "arkadian";
}

export function brandLabelOf(brand: string, displayName?: string | null): string {
  if (displayName && displayName.trim().length > 0) return displayName.trim();
  if (brand === "arkadian") return "Arkadian";
  return "Texas Inference";
}

/**
 * Filters catalog plans strictly to the authenticated organization's brand.
 */
export function filterBrandPlans(
  brand: string,
  plans: readonly AccountCatalogPlan[],
): AccountCatalogPlan[] {
  if (!isSupportedBrand(brand)) return [];
  return plans
    .filter((plan) => plan.brand === brand)
    .slice()
    .sort((a, b) => a.sortOrder - b.sortOrder || a.slug.localeCompare(b.slug));
}

function parseCreditsBigInt(raw: string | bigint | number | null | undefined): bigint {
  if (raw === null || raw === undefined) return 0n;
  if (typeof raw === "bigint") return raw < 0n ? 0n : raw;
  if (typeof raw === "number") {
    if (!Number.isFinite(raw) || raw <= 0) return 0n;
    return BigInt(Math.floor(raw));
  }
  const trimmed = raw.trim();
  if (!/^\d+$/.test(trimmed)) return 0n;
  return BigInt(trimmed);
}

/**
 * Formats an allowance or usage count strictly in plan credits (never cents).
 */
export function formatPlanCredits(raw: string | bigint | number | null | undefined): string {
  const n = parseCreditsBigInt(raw);
  return `${n.toLocaleString("en-US")} plan credits`;
}

/**
 * Compact plan-credits readout for tight surfaces like the Project Chat header.
 */
export function formatPlanCreditsCompact(raw: string | bigint | number | null | undefined): string {
  const n = parseCreditsBigInt(raw);
  const MILLION = 1_000_000n;
  const THOUSAND = 1_000n;
  if (n >= MILLION) {
    const tenths = (n * 10n + MILLION / 2n) / MILLION;
    const whole = tenths / 10n;
    const frac = tenths % 10n;
    const num = frac === 0n ? `${whole}M` : `${whole}.${frac}M`;
    return `${num} plan credits`;
  }
  if (n >= THOUSAND) {
    const tenths = (n * 10n + THOUSAND / 2n) / THOUSAND;
    const whole = tenths / 10n;
    const frac = tenths % 10n;
    const num = frac === 0n ? `${whole}k` : `${whole}.${frac}k`;
    return `${num} plan credits`;
  }
  return `${n.toString()} plan credits`;
}

/**
 * Formats a recurring monthly plan price in whole USD dollars (never cents).
 */
export function formatPlanMonthlyPrice(priceMonthlyUsd: number | null): string | null {
  if (priceMonthlyUsd === null || !Number.isFinite(priceMonthlyUsd) || priceMonthlyUsd <= 0) {
    return null;
  }
  if (Number.isInteger(priceMonthlyUsd)) {
    return `$${priceMonthlyUsd.toLocaleString("en-US")}/mo`;
  }
  return `$${priceMonthlyUsd.toFixed(2)}/mo`;
}

export function computeCreditUtilizationPct(
  usedRaw: string | null | undefined,
  limitRaw: string | null | undefined,
): number {
  const used = parseCreditsBigInt(usedRaw);
  const limit = parseCreditsBigInt(limitRaw);
  if (limit <= 0n) return used > 0n ? 100 : 0;
  const pct = (used * 100n + limit / 2n) / limit;
  return Number(pct > 100n ? 100n : pct);
}

export interface PlanCreditsDisplayModel {
  brand: SupportedBrand;
  brandLabel: string;
  activePlanName: string | null;
  activePlanSlug: string | null;
  activePlanStatus: string | null;
  activePlanRpm: number | null;
  activePlanKeyRpm: number | null;
  activePlanConcurrencyCap: number | null;
  weeklyUsedText: string | null;
  weeklyRemainingText: string | null;
  weeklyLimitText: string | null;
  weeklyCompactRemainingText: string | null;
  weeklyUtilizationPct: number;
  weeklySpent: boolean;
  weeklyResetAt: string | null;
  dailyWindowPresent: boolean;
  dailyUsedText: string | null;
  dailyRemainingText: string | null;
  dailyLimitText: string | null;
  plans: AccountCatalogPlan[];
}

export function buildPlanCreditsDisplayModel(
  snapshot: AccountPlanSnapshot,
): PlanCreditsDisplayModel | null {
  if (!isSupportedBrand(snapshot.brand)) return null;
  if (snapshot.planCredits.unit !== "plan_credits") return null;

  const activePlan =
    snapshot.activePlan && snapshot.activePlan.brand === snapshot.brand
      ? snapshot.activePlan
      : null;
  const weekly = snapshot.planCredits.weekly;
  const daily = snapshot.planCredits.daily;

  return {
    brand: snapshot.brand,
    brandLabel: brandLabelOf(snapshot.brand, snapshot.brandDisplayName),
    activePlanName: activePlan?.name ?? null,
    activePlanSlug: activePlan?.slug ?? null,
    activePlanStatus: activePlan?.status ?? null,
    activePlanRpm: activePlan?.rpm ?? null,
    activePlanKeyRpm: activePlan?.keyRpm ?? null,
    activePlanConcurrencyCap: activePlan?.concurrencyCap ?? null,
    weeklyUsedText: weekly ? formatPlanCredits(weekly.used) : null,
    weeklyRemainingText: weekly ? formatPlanCredits(weekly.remaining) : null,
    weeklyLimitText: weekly ? formatPlanCredits(weekly.limit) : null,
    weeklyCompactRemainingText: weekly ? formatPlanCreditsCompact(weekly.remaining) : null,
    weeklyUtilizationPct: weekly ? computeCreditUtilizationPct(weekly.used, weekly.limit) : 0,
    weeklySpent: weekly?.spent ?? false,
    weeklyResetAt: weekly?.resetAt ?? null,
    dailyWindowPresent: daily !== null,
    dailyUsedText: daily ? formatPlanCredits(daily.used) : null,
    dailyRemainingText: daily ? formatPlanCredits(daily.remaining) : null,
    dailyLimitText: daily ? formatPlanCredits(daily.limit) : null,
    plans: filterBrandPlans(snapshot.brand, snapshot.plans),
  };
}
