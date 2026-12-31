import { render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import { DeskImprovements, formatProbationCountdown } from "../src/components/desk/DeskTabs";
import { useReports } from "../src/stores/reports";

const DAY_MS = 24 * 60 * 60 * 1000;

describe("DeskImprovements probation view (RFC-1 L4)", () => {
  beforeEach(() => {
    useReports.setState({
      reports: [],
      approvedRules: {},
      drafts: {},
      probationRules: [],
    });
  });

  it("formats 7-day probation countdown deterministically", () => {
    const t0 = 1_700_000_000_000;
    expect(formatProbationCountdown(t0, t0)).toBe("Day 1 of 7 (7d left)");
    expect(formatProbationCountdown(t0, t0 + 3 * DAY_MS)).toBe("Day 4 of 7 (4d left)");
    expect(formatProbationCountdown(t0, t0 + 7 * DAY_MS)).toBe("7d complete");
    expect(formatProbationCountdown(Number.NaN, t0)).toBe("Day 1 of 7");
  });

  it("renders probation status, countdown, survival metrics, and quarantine reason", () => {
    const t0 = 1_700_000_000_000;
    const now = t0 + 3 * DAY_MS;
    useReports.getState().setProbationRules([
      {
        id: "prob-1",
        kind: "loop_rule",
        target: "global",
        ruleText: "Run cargo clippy before shipping.",
        status: "probation",
        createdAtMs: t0,
        updatedAtMs: now,
        invocations: 4,
        catches: 1,
        falsePositives: 0,
        quotaDeltaPct: -4,
        regressions: 0,
      },
      {
        id: "prob-2",
        kind: "prompt_tweak",
        target: "global",
        ruleText: "Check lock ordering in async handlers.",
        status: "quarantined",
        createdAtMs: t0 - 2 * DAY_MS,
        updatedAtMs: now,
        invocations: 2,
        catches: 0,
        falsePositives: 0,
        quotaDeltaPct: 0,
        regressions: 1,
        quarantineReason: "Auto-quarantined after 1 regression(s).",
      },
    ]);

    render(<DeskImprovements nowMs={now} />);

    expect(screen.getByText("7-day dogfooding probation")).toBeTruthy();
    expect(screen.getByText("Day 4 of 7 (4d left)")).toBeTruthy();
    expect(screen.getByText("Run cargo clippy before shipping.")).toBeTruthy();
    expect(screen.getByText("4 runs · 1 catches · 0 FP · 0 reg")).toBeTruthy();
    expect(screen.getByText("Auto-quarantined after 1 regression(s).")).toBeTruthy();
  });
});
