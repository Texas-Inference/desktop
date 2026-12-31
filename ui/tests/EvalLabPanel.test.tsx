import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { EvalLabPanel } from "../src/components/EvalLabPanel";
import { fixtureClient } from "../src/core/fixtureClient";
import type { Timeline } from "../src/core/timeline";
import type { HumanGradeRecord, ShootoutReport } from "../src/core/types.gen";
import { resetStores } from "../src/stores/reset";

const EMPTY_TIMELINE: Timeline = {
  description: "eval lab test",
  projects: [],
  chats: [],
  activeChatId: "",
  files: {},
  snapshots: {},
  trees: {},
  steps: [],
};

function makeReport(overrides: Partial<ShootoutReport> = {}): ShootoutReport {
  return {
    runId: "run-1",
    modelName: "Nemotron-3-Super-120B-A12B",
    gymUrl: "http://127.0.0.1:8088",
    createdAtMs: 1_700_000_000_000,
    totalTasks: 2,
    passAt1Pct: 100,
    meanReward: 0.95,
    hallucinationRatePct: 0,
    explicitF1: 0.95,
    implicitF1: 0.9,
    boilerplateAbstentionPct: 100,
    p95LatencyMs: 720,
    gateVerdict: "pass",
    results: [
      {
        taskId: "val-task-01",
        prompt: "Extract the indemnity cap from Section 11.2.",
        completion: "12 months of fees paid.",
        passed: true,
        reward: 0.96,
        hallucinated: false,
        explicitF1: 0.96,
        implicitF1: 0.91,
        boilerplateAbstention: true,
        latencyMs: 650,
        judgeReason: "Exact match.",
      },
      {
        taskId: "val-task-02",
        prompt: "List SLA exclusions from Exhibit B (omitted).",
        completion: "Abstaining: Exhibit B is omitted.",
        passed: true,
        reward: 0.94,
        hallucinated: false,
        explicitF1: 0.94,
        implicitF1: 0.89,
        boilerplateAbstention: true,
        latencyMs: 720,
        judgeReason: "Proper abstention.",
      },
    ],
    ...overrides,
  };
}

describe("EvalLabPanel", () => {
  beforeEach(() => {
    resetStores();
  });

  afterEach(() => {
    cleanup();
    resetStores();
  });

  it("launches a dry-run shootout and renders the side-by-side scorecard", async () => {
    const client = fixtureClient(EMPTY_TIMELINE);
    render(<EvalLabPanel client={client} />);

    expect(screen.getByText(/No shootout runs recorded yet/i)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Gemma 4 31B" }));
    fireEvent.click(screen.getByRole("button", { name: /Run Shootout/i }));

    await waitFor(() => {
      expect(screen.getByText("100.0%")).toBeTruthy();
    });
    expect(screen.getByText("0.94")).toBeTruthy();
    expect(screen.getByText("740 ms")).toBeTruthy();
    expect(screen.getByText("PASS")).toBeTruthy();
  });

  it("supports blind grading and updates the live Cohen's kappa gauge", async () => {
    const client = fixtureClient(EMPTY_TIMELINE, {
      evalLab: {
        reports: [makeReport()],
        grades: [],
      },
    });

    render(<EvalLabPanel client={client} />);
    await waitFor(() => {
      expect(screen.getByText("Nemotron-3-Super-120B-A12B")).toBeTruthy();
    });

    fireEvent.click(screen.getByRole("tab", { name: /Blind Grading & Kappa/i }));

    await waitFor(() => {
      expect(screen.getByText(/val-task-01/)).toBeTruthy();
    });

    const critiqueInput = screen.getByLabelText("Critique for val-task-01");
    fireEvent.change(critiqueInput, { target: { value: "Matches Section 11.2 verbatim." } });

    const passButtons = screen.getAllByRole("button", { name: /^Pass$/i });
    const firstPass = passButtons[0];
    expect(firstPass).toBeTruthy();
    if (firstPass) fireEvent.click(firstPass);

    await waitFor(() => {
      expect(screen.getByTestId("graded-count").textContent).toBe("1 / 20");
    });
    // Single-class grade has zero variance so chance-corrected kappa is 0.00.
    expect(screen.getByTestId("kappa-value").textContent).toBe("0.00");
    expect(screen.getByTestId("kappa-gate-badge").textContent).toContain("NO-GO");
  });

  it("evaluates Gates 2-4 across all passing candidates, not only the highest meanReward run", async () => {
    const grades: HumanGradeRecord[] = Array.from({ length: 20 }, (_, i) => ({
      runId: "run-fast",
      taskId: `cal-${i}`,
      humanPass: i % 2 === 0,
      judgePass: i % 2 === 0,
      critique: "Verified",
      gradedAtMs: 1_700_000_000_000 + i,
    }));

    const slowHighReward = makeReport({
      runId: "run-slow",
      modelName: "Nemotron-3-Super-120B-A12B",
      meanReward: 0.98,
      p95LatencyMs: 4200,
    });
    const fastBalanced = makeReport({
      runId: "run-fast",
      modelName: "Gemma 4 31B",
      meanReward: 0.91,
      p95LatencyMs: 1200,
    });

    const client = fixtureClient(EMPTY_TIMELINE, {
      evalLab: {
        reports: [slowHighReward, fastBalanced],
        grades,
      },
    });

    render(<EvalLabPanel client={client} />);
    await waitFor(() => {
      expect(screen.getByText("Gemma 4 31B")).toBeTruthy();
    });

    fireEvent.click(screen.getByRole("tab", { name: /5-Gate Pipeline Tracker/i }));

    for (let g = 0; g <= 4; g += 1) {
      const gateRow = screen.getByTestId(`pipeline-gate-${g}`);
      expect(gateRow.textContent).toContain("GO");
      expect(gateRow.textContent).not.toContain("NO-GO");
    }
    expect(screen.getByTestId("pipeline-gate-4").textContent).toContain("Gemma 4 31B");
  });

  it("shows all 5 RLVR pipeline gates GO when Gate 0 calibration and Gate 1-3 metrics pass", async () => {
    const grades: HumanGradeRecord[] = Array.from({ length: 20 }, (_, i) => ({
      runId: "run-1",
      taskId: `cal-${i}`,
      humanPass: i % 2 === 0,
      judgePass: i % 2 === 0,
      critique: "Verified",
      gradedAtMs: 1_700_000_000_000 + i,
    }));

    const client = fixtureClient(EMPTY_TIMELINE, {
      evalLab: {
        reports: [makeReport()],
        grades,
      },
    });

    render(<EvalLabPanel client={client} />);
    await waitFor(() => {
      expect(screen.getByText("Nemotron-3-Super-120B-A12B")).toBeTruthy();
    });

    fireEvent.click(screen.getByRole("tab", { name: /5-Gate Pipeline Tracker/i }));

    for (let g = 0; g <= 4; g += 1) {
      const gateRow = screen.getByTestId(`pipeline-gate-${g}`);
      expect(gateRow.textContent).toContain("GO");
      expect(gateRow.textContent).not.toContain("NO-GO");
    }
  });
});
