/**
 * Pure domain types, locked pricing constants, and Amdahl-bounded build time
 * estimator for Texas Inference CI (ti-ci).
 */

export type CiVcpuTier = 2 | 4 | 8 | 16;

export const CI_VCPU_TIERS: readonly CiVcpuTier[] = [2, 4, 8, 16];

/** Upper clamp for a single local run duration (24 hours in milliseconds). */
export const MAX_RUN_DURATION_MS = 24 * 60 * 60 * 1000;

export interface CiProjectConfig {
  /** Whether Texas Inference CI (ti-ci) is enabled for the active workspace. */
  enabled: boolean;
  /** Selected vCPU tier for remote CI runs. */
  vcpuTier: CiVcpuTier;
  /**
   * Opt-in warm NVMe build cache ($0.20/GB-mo, post-quantum encryption at rest).
   * When false (default), runs use ephemeral storage ($0 extra, purged after every run).
   */
  warmCacheEnabled: boolean;
}

export const DEFAULT_CI_PROJECT_CONFIG: CiProjectConfig = {
  enabled: false,
  vcpuTier: 4,
  warmCacheEnabled: false,
};

export interface LocalRunSample {
  /** Observed local build or test wall duration in positive milliseconds. */
  durationMs: number;
  /** Epoch timestamp (ms) when the sample was recorded. */
  recordedAt: number;
  /** Optional command label for the run. */
  label?: string;
}

export interface CiBuildEstimate {
  sampleCount: number;
  /** Median local run duration in milliseconds. */
  baselineMs: number;
  /** Projected wall time in milliseconds for the selected TI CI vCPU tier. */
  projectedMs: number;
  /** Projected wall time in milliseconds on standard GitHub ubuntu-latest (2 vCPUs). */
  githubUbuntuLatestMs: number;
  /** Estimated wall time saved (positive means faster than GitHub ubuntu-latest). */
  timeSavedMs: number;
  /** Ratio of GitHub ubuntu-latest wall time to projected TI CI wall time. */
  speedupVsGithub: number;
}

/** Locked Texas Inference CI unit pricing constants. */
export const TI_CI_PRICING = {
  standaloneUsdPer1kVcpuMin: 1.0,
  codingPlanUsdPer1kVcpuMin: 0.8,
  desktopBonusUsdPer1kVcpuMin: 0.72,
  ephemeralExtraUsd: 0,
  warmCacheUsdPerGbMonth: 0.2,
} as const;

export type CiPlanTier = "starter" | "pro" | "max";

export interface CiPlanAllowance {
  id: CiPlanTier;
  name: string;
  /** Free monthly vCPU-minutes included with this TI Connect Coding Plan tier. */
  includedVcpuMin: number;
  /** Overage rate in USD per 1,000 vCPU-minutes beyond the free allowance. */
  overageUsdPer1kVcpuMin: number;
}

/** Locked TI Connect Coding Plan CI allowances and overage rates. */
export const TI_CI_PLAN_ALLOWANCES: readonly CiPlanAllowance[] = [
  { id: "starter", name: "Starter", includedVcpuMin: 1_000, overageUsdPer1kVcpuMin: 1.25 },
  { id: "pro", name: "Pro", includedVcpuMin: 3_000, overageUsdPer1kVcpuMin: 1.0 },
  { id: "max", name: "Max", includedVcpuMin: 10_000, overageUsdPer1kVcpuMin: 0.3 },
] as const;

export interface CiMonthlySpendSummary {
  includedVcpuMin: number;
  usedVcpuMin: number;
  remainingFreeVcpuMin: number;
  overageVcpuMin: number;
  overageUsd: number;
  pctOfIncluded: number;
}

/** Computes monthly CI allowance consumption and estimated overage spend for a plan tier. */
export function computeCiMonthlySpend(
  usedVcpuMin: number,
  plan: CiPlanAllowance,
): CiMonthlySpendSummary {
  const safeUsed = Number.isFinite(usedVcpuMin) && usedVcpuMin > 0 ? Math.round(usedVcpuMin) : 0;
  const remainingFreeVcpuMin = Math.max(0, plan.includedVcpuMin - safeUsed);
  const overageVcpuMin = Math.max(0, safeUsed - plan.includedVcpuMin);
  const overageUsd = (overageVcpuMin / 1_000) * plan.overageUsdPer1kVcpuMin;
  const pctOfIncluded =
    plan.includedVcpuMin > 0
      ? Math.min(100, Math.round((safeUsed / plan.includedVcpuMin) * 100))
      : 0;
  return {
    includedVcpuMin: plan.includedVcpuMin,
    usedVcpuMin: safeUsed,
    remainingFreeVcpuMin,
    overageVcpuMin,
    overageUsd,
    pctOfIncluded,
  };
}

/**
 * Amdahl scaling parameters for typical repository build and test workloads:
 * - Parallel fraction p = 0.78, serial floor s = 0.22 (checkout, setup, linking).
 * - Local workstation reference concurrency = 4 effective vCPUs.
 * - GitHub ubuntu-latest baseline = 2 vCPUs with 1.15x shared-VM overhead.
 */
const AMDAHL_PARALLEL_FRACTION = 0.78;
const AMDAHL_SERIAL_FRACTION = 1 - AMDAHL_PARALLEL_FRACTION;
const LOCAL_REFERENCE_VCPUS = 4;
const GITHUB_UBUNTU_LATEST_VCPUS = 2;
const GITHUB_SHARED_VM_OVERHEAD = 1.15;

/** Checks whether an unknown value is a valid TI CI vCPU tier. */
export function isCiVcpuTier(value: unknown): value is CiVcpuTier {
  return value === 2 || value === 4 || value === 8 || value === 16;
}

/**
 * Validates and clamps a run duration to [1, MAX_RUN_DURATION_MS] integer ms.
 * Returns null for non-finite or non-positive values.
 */
export function normalizeRunDurationMs(ms: number): number | null {
  if (!Number.isFinite(ms) || ms <= 0) return null;
  const clamped = Math.min(MAX_RUN_DURATION_MS, ms);
  return Math.max(1, Math.round(clamped));
}

/** Amdahl wall-time factor for a given vCPU count relative to 1 vCPU. */
function amdahlTimeFactor(vcpus: number): number {
  return AMDAHL_SERIAL_FRACTION + AMDAHL_PARALLEL_FRACTION / vcpus;
}

/** Computes the median of a non-empty array of finite positive numbers. */
export function median(values: readonly number[]): number {
  const sorted = [...values].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  const midVal = sorted[mid] ?? 0;
  if (sorted.length % 2 === 1) {
    return midVal;
  }
  const prevVal = sorted[mid - 1] ?? midVal;
  return (prevVal + midVal) / 2;
}

/**
 * Projects TI CI wall time and estimated time saved compared to GitHub ubuntu-latest
 * from historical local run durations for the active workspace.
 * Returns null when there are no valid positive local run samples.
 */
export function estimateBuildTime(
  samples: readonly LocalRunSample[],
  vcpuTier: CiVcpuTier,
): CiBuildEstimate | null {
  const validDurations: number[] = [];
  for (const s of samples) {
    const normalized = normalizeRunDurationMs(s.durationMs);
    if (normalized !== null) validDurations.push(normalized);
  }
  if (validDurations.length === 0) return null;

  const baselineMs = Math.max(1, Math.min(MAX_RUN_DURATION_MS, Math.round(median(validDurations))));
  const refFactor = amdahlTimeFactor(LOCAL_REFERENCE_VCPUS);
  const tierFactor = amdahlTimeFactor(vcpuTier);
  const githubFactor = amdahlTimeFactor(GITHUB_UBUNTU_LATEST_VCPUS) * GITHUB_SHARED_VM_OVERHEAD;

  const projectedMs = Math.max(1, Math.round((baselineMs * tierFactor) / refFactor));
  const githubUbuntuLatestMs = Math.max(1, Math.round((baselineMs * githubFactor) / refFactor));
  const timeSavedMs = githubUbuntuLatestMs - projectedMs;
  const speedupVsGithub = projectedMs > 0 ? githubUbuntuLatestMs / projectedMs : 1;

  return {
    sampleCount: validDurations.length,
    baselineMs,
    projectedMs,
    githubUbuntuLatestMs,
    timeSavedMs,
    speedupVsGithub,
  };
}

/** Formats a millisecond duration into compact human-readable form. */
export function formatDurationMs(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "0s";
  if (ms < 1000) return "< 1s";
  const totalSeconds = Math.round(ms / 1000);
  const hours = Math.floor(totalSeconds / 3600);
  const minutes = Math.floor((totalSeconds % 3600) / 60);
  const seconds = totalSeconds % 60;

  if (hours > 0) {
    return minutes > 0 ? `${hours}h ${minutes}m` : `${hours}h`;
  }
  if (minutes > 0) {
    return seconds > 0 ? `${minutes}m ${seconds}s` : `${minutes}m`;
  }
  return `${seconds}s`;
}
