/**
 * Pure BigInt coding-plan utilization & burn-rate pacing calculator.
 *
 * All quota math uses integer BigInt arithmetic (basis points = 1/100th of 1%)
 * so large token allowances never lose precision to IEEE-754 floating point.
 */

export type WindowKind = "daily" | "weekly" | "monthly";

export type PacingStatus = "under" | "on_track" | "elevated" | "capped";

export interface QuotaWindowInput {
  kind: WindowKind;
  /** Tokens used in the current cycle window (>= 0n). */
  used: bigint;
  /** Total token allowance for the cycle window (>= 0n). */
  limit: bigint;
  /** Whole seconds elapsed in the current cycle window (>= 0n). */
  elapsedSeconds: bigint;
  /** Total whole seconds in the cycle window (> 0n). */
  totalSeconds: bigint;
}

export interface WindowMetrics {
  kind: WindowKind;
  used: bigint;
  limit: bigint;
  remaining: bigint;
  /** Utilization in integer basis points (10000n = 100%). */
  utilizationBps: bigint;
  /** Whole-percent utilization rounded half-up (0..100, or >100 if over-limit). */
  utilizationPct: number;
  /** Projected end-of-cycle utilization in integer basis points. */
  projectedBps: bigint;
  /** Projected end-of-cycle utilization in whole percent rounded half-up. */
  projectedPct: number;
  /** Current burn rate in tokens per 24-hour day (integer BigInt, rounded half-up). */
  burnRatePerDay: bigint;
  /** Remaining whole days until reset (ceiling). */
  daysLeft: number;
  /** Remaining whole seconds until reset. */
  remainingSeconds: bigint;
  /** Pacing classification based on utilization and projected end-of-cycle burn. */
  pacing: PacingStatus;
}

export interface BatchTaskSuggestion {
  id: string;
  title: string;
  description: string;
  /** Estimated token budget for running this batch task. */
  estimatedTokens: bigint;
  /** Ready-to-run prompt template for the coding agent. */
  prompt: string;
}

export interface ResetNudge {
  /** Active when monthly utilization < 40% and <= 5 days remain in the cycle. */
  active: boolean;
  reason: string | null;
  unusedTokens: bigint;
  daysLeft: number;
  utilizationPct: number;
  suggestedTasks: BatchTaskSuggestion[];
}

export interface CodingPlanInput {
  planName: string;
  daily: Omit<QuotaWindowInput, "kind">;
  weekly: Omit<QuotaWindowInput, "kind">;
  monthly: Omit<QuotaWindowInput, "kind">;
}

export interface CodingPlanSummary {
  planName: string;
  daily: WindowMetrics;
  weekly: WindowMetrics;
  monthly: WindowMetrics;
  nudge: ResetNudge;
}

export const SECONDS_PER_DAY = 86_400n;
export const SECONDS_PER_WEEK = 7n * SECONDS_PER_DAY;
export const SECONDS_PER_MONTH = 30n * SECONDS_PER_DAY;

/** Under-utilization nudge thresholds: < 40% used with <= 5 days remaining. */
export const NUDGE_MAX_UTILIZATION_BPS = 4_000n;
export const NUDGE_MAX_DAYS_LEFT = 5;

export const BATCH_TASK_CATALOG: readonly BatchTaskSuggestion[] = [
  {
    id: "test-coverage-sweep",
    title: "Repo-wide unit test sweep",
    description: "Generate missing unit and boundary tests for core modules and pure helpers.",
    estimatedTokens: 4_000_000n,
    prompt:
      "Audit test coverage across core modules, write targeted unit tests for uncovered branches and edge cases, and run the test suite to verify.",
  },
  {
    id: "security-hardening-audit",
    title: "Security & dependency audit",
    description: "Review auth boundaries, input validation, secret handling, and outdated deps.",
    estimatedTokens: 3_000_000n,
    prompt:
      "Run a security review across input validation, secret handling, and subprocess boundaries. List concrete findings with file paths and propose minimal fixes.",
  },
  {
    id: "refactor-lint-cleanup",
    title: "Dead-code & strict-type cleanup",
    description: "Eliminate unused exports, tighten types, and simplify duplicated logic.",
    estimatedTokens: 2_500_000n,
    prompt:
      "Identify dead code, duplicate helpers, and weak types in the repository. Propose a small, behavior-preserving cleanup patch and verify typecheck and tests.",
  },
  {
    id: "perf-hotpath-review",
    title: "Hot-path performance review",
    description: "Profile hot loops, allocations, and redundant re-renders in critical paths.",
    estimatedTokens: 2_000_000n,
    prompt:
      "Inspect hot paths for avoidable allocations, quadratic scans, or unnecessary React re-renders. Recommend measurable optimizations with benchmarks.",
  },
  {
    id: "docs-architecture-refresh",
    title: "Architecture & onboarding docs pass",
    description: "Sync READMEs, module docstrings, and runbooks with the current implementation.",
    estimatedTokens: 1_500_000n,
    prompt:
      "Compare docs and module comments against the current codebase and update stale instructions, commands, and diagrams.",
  },
];

/** Integer division rounded half-up for non-negative BigInts. */
export function divRoundHalfUp(numerator: bigint, denominator: bigint): bigint {
  if (denominator <= 0n || numerator <= 0n) return 0n;
  return (numerator * 2n + denominator) / (denominator * 2n);
}

/** Clamps a BigInt to >= 0n. */
function clampNonNegative(value: bigint): bigint {
  return value < 0n ? 0n : value;
}

/** Computes integer utilization in basis points (10000n = 100.00%). */
export function computeUtilizationBps(used: bigint, limit: bigint): bigint {
  const safeUsed = clampNonNegative(used);
  if (limit <= 0n) return safeUsed > 0n ? 10_000n : 0n;
  return divRoundHalfUp(safeUsed * 10_000n, limit);
}

/** Converts basis points to whole integer percent (rounded half-up). */
export function bpsToPct(bps: bigint): number {
  return Number(divRoundHalfUp(clampNonNegative(bps), 100n));
}

/** Computes remaining seconds and ceiling whole days left in a window. */
export function computeRemainingTime(
  elapsedSeconds: bigint,
  totalSeconds: bigint,
): { remainingSeconds: bigint; daysLeft: number } {
  const safeTotal = clampNonNegative(totalSeconds);
  const safeElapsed = clampNonNegative(elapsedSeconds);
  if (safeTotal <= safeElapsed) {
    return { remainingSeconds: 0n, daysLeft: 0 };
  }
  const remainingSeconds = safeTotal - safeElapsed;
  const daysLeft = Number((remainingSeconds + SECONDS_PER_DAY - 1n) / SECONDS_PER_DAY);
  return { remainingSeconds, daysLeft };
}

/**
 * Projects end-of-cycle utilization in basis points using exact BigInt math:
 * projectedBps = roundHalfUp((used * totalSeconds * 10000) / (limit * elapsedSeconds))
 */
export function computeProjectedBps(
  used: bigint,
  limit: bigint,
  elapsedSeconds: bigint,
  totalSeconds: bigint,
): bigint {
  const safeUsed = clampNonNegative(used);
  const safeElapsed = clampNonNegative(elapsedSeconds);
  const safeTotal = clampNonNegative(totalSeconds);
  if (limit <= 0n || safeTotal <= 0n) return safeUsed > 0n ? 10_000n : 0n;
  if (safeElapsed <= 0n) return computeUtilizationBps(safeUsed, limit);
  if (safeElapsed >= safeTotal) return computeUtilizationBps(safeUsed, limit);
  return divRoundHalfUp(safeUsed * safeTotal * 10_000n, limit * safeElapsed);
}

/** Computes daily burn rate in tokens per 24h day using pure BigInt arithmetic. */
export function computeBurnRatePerDay(used: bigint, elapsedSeconds: bigint): bigint {
  const safeUsed = clampNonNegative(used);
  const safeElapsed = clampNonNegative(elapsedSeconds);
  if (safeUsed === 0n || safeElapsed === 0n) return 0n;
  return divRoundHalfUp(safeUsed * SECONDS_PER_DAY, safeElapsed);
}

/** Classifies pacing status from current and projected basis points. */
export function classifyPacing(utilizationBps: bigint, projectedBps: bigint): PacingStatus {
  if (utilizationBps >= 10_000n) return "capped";
  if (projectedBps > 10_500n) return "elevated";
  if (projectedBps < 6_000n) return "under";
  return "on_track";
}

/** Computes full burn-rate and pacing metrics for a single quota window. */
export function calculateWindowMetrics(input: QuotaWindowInput): WindowMetrics {
  const used = clampNonNegative(input.used);
  const limit = clampNonNegative(input.limit);
  const remaining = limit > used ? limit - used : 0n;
  const utilizationBps = computeUtilizationBps(used, limit);
  const utilizationPct = bpsToPct(utilizationBps);
  const projectedBps = computeProjectedBps(used, limit, input.elapsedSeconds, input.totalSeconds);
  const projectedPct = bpsToPct(projectedBps);
  const burnRatePerDay = computeBurnRatePerDay(used, input.elapsedSeconds);
  const { remainingSeconds, daysLeft } = computeRemainingTime(
    input.elapsedSeconds,
    input.totalSeconds,
  );
  const pacing = classifyPacing(utilizationBps, projectedBps);

  return {
    kind: input.kind,
    used,
    limit,
    remaining,
    utilizationBps,
    utilizationPct,
    projectedBps,
    projectedPct,
    burnRatePerDay,
    daysLeft,
    remainingSeconds,
    pacing,
  };
}

/**
 * Selects suggested batch tasks that make productive use of remaining quota.
 * Prefers tasks that fit within `unusedTokens`; falls back to the lightest task
 * when remaining quota is positive but smaller than the smallest catalog item.
 */
export function selectSuggestedBatchTasks(
  unusedTokens: bigint,
  catalog: readonly BatchTaskSuggestion[] = BATCH_TASK_CATALOG,
): BatchTaskSuggestion[] {
  if (unusedTokens <= 0n || catalog.length === 0) return [];
  const fitting = catalog.filter((t) => t.estimatedTokens <= unusedTokens);
  if (fitting.length > 0) return fitting;
  const sorted = [...catalog].sort((a, b) =>
    a.estimatedTokens < b.estimatedTokens ? -1 : a.estimatedTokens > b.estimatedTokens ? 1 : 0,
  );
  const smallest = sorted[0];
  return smallest ? [smallest] : [];
}

/**
 * Evaluates the reset nudge rule:
 * Active when monthly utilization is strictly below 40% (< 4000 bps)
 * AND <= 5 days remain in the billing cycle (with unused tokens remaining).
 */
export function evaluateResetNudge(
  monthly: WindowMetrics,
  catalog: readonly BatchTaskSuggestion[] = BATCH_TASK_CATALOG,
): ResetNudge {
  const underThreshold = monthly.utilizationBps < NUDGE_MAX_UTILIZATION_BPS;
  const nearReset = monthly.daysLeft <= NUDGE_MAX_DAYS_LEFT;
  const hasUnused = monthly.limit > 0n && monthly.remaining > 0n;
  const active = underThreshold && nearReset && hasUnused;

  const dayWord = monthly.daysLeft === 1 ? "day" : "days";
  const reason = active
    ? `${monthly.utilizationPct}% of your monthly coding-plan allowance is used with ${monthly.daysLeft} ${dayWord} left before reset (${formatTokens(monthly.remaining)} unused tokens).`
    : null;

  return {
    active,
    reason,
    unusedTokens: monthly.remaining,
    daysLeft: monthly.daysLeft,
    utilizationPct: monthly.utilizationPct,
    suggestedTasks: active ? selectSuggestedBatchTasks(monthly.remaining, catalog) : [],
  };
}

/** Computes the complete daily, weekly, monthly summary and reset nudge. */
export function calculateCodingPlan(
  input: CodingPlanInput,
  catalog: readonly BatchTaskSuggestion[] = BATCH_TASK_CATALOG,
): CodingPlanSummary {
  const daily = calculateWindowMetrics({ kind: "daily", ...input.daily });
  const weekly = calculateWindowMetrics({ kind: "weekly", ...input.weekly });
  const monthly = calculateWindowMetrics({ kind: "monthly", ...input.monthly });
  const nudge = evaluateResetNudge(monthly, catalog);

  return {
    planName: input.planName,
    daily,
    weekly,
    monthly,
    nudge,
  };
}

/**
 * Formats a BigInt token count cleanly (e.g. `12.4M`, `850k`, `420`) using pure
 * BigInt arithmetic with zero floating-point overflow.
 */
export function formatTokens(n: bigint): string {
  const v = clampNonNegative(n);
  const BILLION = 1_000_000_000n;
  const MILLION = 1_000_000n;
  const THOUSAND = 1_000n;

  if (v >= BILLION) {
    const tenths = divRoundHalfUp(v * 10n, BILLION);
    const whole = tenths / 10n;
    const frac = tenths % 10n;
    return frac === 0n ? `${whole}B` : `${whole}.${frac}B`;
  }
  if (v >= MILLION) {
    const tenths = divRoundHalfUp(v * 10n, MILLION);
    const whole = tenths / 10n;
    const frac = tenths % 10n;
    return frac === 0n ? `${whole}M` : `${whole}.${frac}M`;
  }
  if (v >= THOUSAND) {
    const tenths = divRoundHalfUp(v * 10n, THOUSAND);
    const whole = tenths / 10n;
    const frac = tenths % 10n;
    return frac === 0n ? `${whole}k` : `${whole}.${frac}k`;
  }
  return v.toString();
}

/**
 * Default local snapshot used when no live plan telemetry stream is attached yet.
 * Demonstrates a realistic end-of-cycle under-utilization state (28% used, 4 days left).
 */
export const DEFAULT_CODING_PLAN_INPUT: CodingPlanInput = {
  planName: "Texas Inference Coding Plan",
  daily: {
    used: 420_000n,
    limit: 2_000_000n,
    elapsedSeconds: 43_200n, // 12h
    totalSeconds: SECONDS_PER_DAY,
  },
  weekly: {
    used: 4_800_000n,
    limit: 12_500_000n,
    elapsedSeconds: 4n * SECONDS_PER_DAY,
    totalSeconds: SECONDS_PER_WEEK,
  },
  monthly: {
    used: 14_000_000n,
    limit: 50_000_000n,
    elapsedSeconds: 26n * SECONDS_PER_DAY, // 4 days left
    totalSeconds: SECONDS_PER_MONTH,
  },
};
