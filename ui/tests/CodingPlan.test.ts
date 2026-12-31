import { describe, expect, it } from "vitest";
import {
  BATCH_TASK_CATALOG,
  bpsToPct,
  calculateCodingPlan,
  calculateWindowMetrics,
  classifyPacing,
  computeBurnRatePerDay,
  computeProjectedBps,
  computeRemainingTime,
  computeUtilizationBps,
  DEFAULT_CODING_PLAN_INPUT,
  divRoundHalfUp,
  evaluateResetNudge,
  formatTokens,
  SECONDS_PER_DAY,
  SECONDS_PER_MONTH,
  SECONDS_PER_WEEK,
  selectSuggestedBatchTasks,
  type CodingPlanInput,
} from "../src/lib/codingPlan";

describe("codingPlan pure BigInt math", () => {
  it("rounds integer division half-up and guards non-positive inputs", () => {
    expect(divRoundHalfUp(1n, 2n)).toBe(1n);
    expect(divRoundHalfUp(3n, 2n)).toBe(2n);
    expect(divRoundHalfUp(2n, 5n)).toBe(0n);
    expect(divRoundHalfUp(3n, 5n)).toBe(1n);
    expect(divRoundHalfUp(10n, 0n)).toBe(0n);
    expect(divRoundHalfUp(-5n, 2n)).toBe(0n);
  });

  it("computes exact utilization basis points even above Number.MAX_SAFE_INTEGER", () => {
    // 10^20 tokens limit, 39.99% used -> exact 3999 bps without float drift
    const limit = 100_000_000_000_000_000_000n;
    const used = 39_990_000_000_000_000_000n;
    expect(computeUtilizationBps(used, limit)).toBe(3_999n);
    expect(bpsToPct(3_999n)).toBe(40);
    expect(computeUtilizationBps(0n, 0n)).toBe(0n);
    expect(computeUtilizationBps(100n, 0n)).toBe(10_000n);
  });

  it("computes projected end-of-cycle utilization and burn rate per day", () => {
    // 15M used out of 50M after 15 of 30 days -> 30% used, 60% projected, 1M/day
    const proj = computeProjectedBps(
      15_000_000n,
      50_000_000n,
      15n * SECONDS_PER_DAY,
      SECONDS_PER_MONTH,
    );
    expect(proj).toBe(6_000n);
    expect(bpsToPct(proj)).toBe(60);
    expect(computeBurnRatePerDay(15_000_000n, 15n * SECONDS_PER_DAY)).toBe(1_000_000n);

    // Zero elapsed seconds falls back to current utilization
    expect(computeProjectedBps(5_000n, 10_000n, 0n, SECONDS_PER_DAY)).toBe(5_000n);
    expect(computeBurnRatePerDay(5_000n, 0n)).toBe(0n);

    // Elapsed >= total locks projection to actual utilization
    expect(
      computeProjectedBps(25_000_000n, 50_000_000n, SECONDS_PER_MONTH, SECONDS_PER_MONTH),
    ).toBe(5_000n);
  });

  it("computes remaining seconds and ceiling days left", () => {
    // Exactly 5 days left
    expect(computeRemainingTime(25n * SECONDS_PER_DAY, 30n * SECONDS_PER_DAY)).toEqual({
      remainingSeconds: 5n * SECONDS_PER_DAY,
      daysLeft: 5,
    });
    // 4 days + 1 second left -> ceil to 5 days
    expect(computeRemainingTime(25n * SECONDS_PER_DAY + 1n, 30n * SECONDS_PER_DAY)).toEqual({
      remainingSeconds: 5n * SECONDS_PER_DAY - 1n,
      daysLeft: 5,
    });
    // 1 second left -> 1 day left
    expect(computeRemainingTime(SECONDS_PER_MONTH - 1n, SECONDS_PER_MONTH)).toEqual({
      remainingSeconds: 1n,
      daysLeft: 1,
    });
    // Past cycle end -> 0
    expect(computeRemainingTime(SECONDS_PER_MONTH + 10n, SECONDS_PER_MONTH)).toEqual({
      remainingSeconds: 0n,
      daysLeft: 0,
    });
  });

  it("classifies pacing across under, on_track, elevated, and capped states", () => {
    expect(classifyPacing(10_000n, 12_000n)).toBe("capped");
    expect(classifyPacing(11_500n, 11_500n)).toBe("capped");
    expect(classifyPacing(7_000n, 11_000n)).toBe("elevated");
    expect(classifyPacing(4_000n, 8_500n)).toBe("on_track");
    expect(classifyPacing(2_000n, 4_500n)).toBe("under");
  });

  it("formats BigInt token counts cleanly across units", () => {
    expect(formatTokens(0n)).toBe("0");
    expect(formatTokens(999n)).toBe("999");
    expect(formatTokens(1_000n)).toBe("1k");
    expect(formatTokens(1_250n)).toBe("1.3k");
    expect(formatTokens(420_000n)).toBe("420k");
    expect(formatTokens(14_000_000n)).toBe("14M");
    expect(formatTokens(12_450_000n)).toBe("12.5M");
    expect(formatTokens(2_500_000_000n)).toBe("2.5B");
  });
});

describe("codingPlan under-utilization nudge rules", () => {
  it("activates nudge when monthly utilization < 40% AND daysLeft <= 5", () => {
    const monthly = calculateWindowMetrics({
      kind: "monthly",
      used: 19_990_000n, // 39.98% (< 4000 bps)
      limit: 50_000_000n,
      elapsedSeconds: 25n * SECONDS_PER_DAY, // exactly 5 days left
      totalSeconds: SECONDS_PER_MONTH,
    });
    const nudge = evaluateResetNudge(monthly);
    expect(nudge.active).toBe(true);
    expect(nudge.daysLeft).toBe(5);
    expect(nudge.unusedTokens).toBe(30_010_000n);
    expect(nudge.reason).toContain("5 days left");
    expect(nudge.suggestedTasks.length).toBe(BATCH_TASK_CATALOG.length);
  });

  it("does NOT activate nudge at exactly 40% utilization", () => {
    const monthly = calculateWindowMetrics({
      kind: "monthly",
      used: 20_000_000n, // exactly 40.00% (4000 bps)
      limit: 50_000_000n,
      elapsedSeconds: 27n * SECONDS_PER_DAY, // 3 days left
      totalSeconds: SECONDS_PER_MONTH,
    });
    const nudge = evaluateResetNudge(monthly);
    expect(nudge.active).toBe(false);
    expect(nudge.reason).toBeNull();
    expect(nudge.suggestedTasks).toEqual([]);
  });

  it("does NOT activate nudge when > 5 days remain even if utilization < 40%", () => {
    const monthly = calculateWindowMetrics({
      kind: "monthly",
      used: 5_000_000n, // 10%
      limit: 50_000_000n,
      elapsedSeconds: 24n * SECONDS_PER_DAY, // 6 days left
      totalSeconds: SECONDS_PER_MONTH,
    });
    const nudge = evaluateResetNudge(monthly);
    expect(nudge.active).toBe(false);
    expect(nudge.daysLeft).toBe(6);
    expect(nudge.suggestedTasks).toEqual([]);
  });

  it("selects fitting batch tasks and falls back to smallest task when remaining quota is small", () => {
    expect(selectSuggestedBatchTasks(0n)).toEqual([]);
    const medium = selectSuggestedBatchTasks(2_200_000n);
    expect(medium.every((t) => t.estimatedTokens <= 2_200_000n)).toBe(true);
    expect(medium.length).toBe(2);

    const tiny = selectSuggestedBatchTasks(500_000n);
    expect(tiny.length).toBe(1);
    expect(tiny[0]?.id).toBe("docs-architecture-refresh");
  });

  it("calculates full daily, weekly, monthly summary from CodingPlanInput", () => {
    const summary = calculateCodingPlan(DEFAULT_CODING_PLAN_INPUT);
    expect(summary.daily.utilizationPct).toBe(21);
    expect(summary.weekly.utilizationPct).toBe(38);
    expect(summary.monthly.utilizationPct).toBe(28);
    expect(summary.monthly.daysLeft).toBe(4);
    expect(summary.monthly.projectedPct).toBe(32);
    expect(summary.nudge.active).toBe(true);
    expect(summary.nudge.suggestedTasks.length).toBeGreaterThan(0);

    const onTrackInput: CodingPlanInput = {
      planName: "Pro",
      daily: {
        used: 1_000_000n,
        limit: 2_000_000n,
        elapsedSeconds: 43_200n,
        totalSeconds: SECONDS_PER_DAY,
      },
      weekly: {
        used: 6_000_000n,
        limit: 10_000_000n,
        elapsedSeconds: 4n * SECONDS_PER_DAY,
        totalSeconds: SECONDS_PER_WEEK,
      },
      monthly: {
        used: 35_000_000n,
        limit: 50_000_000n,
        elapsedSeconds: 26n * SECONDS_PER_DAY,
        totalSeconds: SECONDS_PER_MONTH,
      },
    };
    const onTrack = calculateCodingPlan(onTrackInput);
    expect(onTrack.monthly.pacing).toBe("on_track");
    expect(onTrack.nudge.active).toBe(false);
  });
});
