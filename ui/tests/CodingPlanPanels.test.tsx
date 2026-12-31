import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { CodingPlanPanel } from "../src/components/CodingPlanPanel";
import { IdeBootstrapPanel } from "../src/components/IdeBootstrapPanel";
import { SettingsModal } from "../src/components/SettingsModal";
import { applyEvent } from "../src/core/dispatch";
import { fixtureClient } from "../src/core/fixtureClient";
import {
  DEFAULT_CODING_PLAN_INPUT,
  SECONDS_PER_DAY,
  SECONDS_PER_MONTH,
  SECONDS_PER_WEEK,
  type CodingPlanInput,
} from "../src/lib/codingPlan";
import { IDE_TOOL_LIST } from "../src/lib/ideBootstrap";
import { useProjects } from "../src/stores/projects";
import { useQuota } from "../src/stores/quota";
import { team } from "./replay";

describe("CodingPlanPanel", () => {
  it("renders daily, weekly, and monthly meters and the under-utilization reset nudge", () => {
    const onRun = vi.fn();
    render(<CodingPlanPanel input={DEFAULT_CODING_PLAN_INPUT} onRunBatchTask={onRun} />);

    expect(screen.getByRole("meter", { name: "Daily coding-plan utilization" })).toHaveAttribute(
      "aria-valuenow",
      "21",
    );
    expect(screen.getByRole("meter", { name: "Weekly coding-plan utilization" })).toHaveAttribute(
      "aria-valuenow",
      "38",
    );
    expect(screen.getByRole("meter", { name: "Monthly coding-plan utilization" })).toHaveAttribute(
      "aria-valuenow",
      "28",
    );

    const nudge = screen.getByRole("status", { name: "Under-utilization reset nudge" });
    expect(nudge).toBeInTheDocument();
    expect(
      within(nudge).getByText(/28% of your monthly coding-plan allowance/),
    ).toBeInTheDocument();
    expect(within(nudge).getByText(/4 days left before reset/)).toBeInTheDocument();

    const runButtons = within(nudge).getAllByRole("button", { name: /Do it/ });
    expect(runButtons.length).toBeGreaterThan(0);
    const firstBtn = runButtons[0];
    expect(firstBtn).toBeDefined();
    if (firstBtn) fireEvent.click(firstBtn);
    expect(onRun).toHaveBeenCalledTimes(1);
    expect(onRun.mock.calls[0]?.[0]?.id).toBe("test-coverage-sweep");
  });

  it("hides the reset nudge when utilization is >= 40% or > 5 days remain", () => {
    const healthyInput: CodingPlanInput = {
      planName: "Coding Plan Pro",
      daily: {
        used: 1_200_000n,
        limit: 2_000_000n,
        elapsedSeconds: 43_200n,
        totalSeconds: SECONDS_PER_DAY,
      },
      weekly: {
        used: 7_500_000n,
        limit: 12_500_000n,
        elapsedSeconds: 4n * SECONDS_PER_DAY,
        totalSeconds: SECONDS_PER_WEEK,
      },
      monthly: {
        used: 32_000_000n,
        limit: 50_000_000n,
        elapsedSeconds: 26n * SECONDS_PER_DAY,
        totalSeconds: SECONDS_PER_MONTH,
      },
    };
    render(<CodingPlanPanel input={healthyInput} />);
    expect(screen.queryByRole("status", { name: "Under-utilization reset nudge" })).toBeNull();
  });

  it("renders live QuotaUpdated telemetry, shows live burn alongside cooldown, and clears expired cooldown", () => {
    vi.useFakeTimers();
    try {
      const baseNow = 1_800_000_000_000;
      vi.setSystemTime(baseNow);
      useQuota.getState().reset();
      applyEvent({
        type: "quota_updated",
        billingMode: "coding_plan",
        frontierSlotsActive: 2,
        frontierSlotsMax: 3,
        frontierPausedUntilMs: baseNow + 2_000,
        localSlotsActive: 1,
        localSlotsMax: 2,
        dailyPct: 35,
        weeklyPct: 40,
        monthlyPct: 22,
      });

      render(<CodingPlanPanel input={DEFAULT_CODING_PLAN_INPUT} />);
      const live = screen.getByTestId("live-quota-governor");
      expect(live).toHaveTextContent("Coding Plan");
      expect(live).toHaveTextContent("2/3");
      expect(live).toHaveTextContent("1/2");
      expect(live).toHaveTextContent("429 cooldown active");
      expect(live).toHaveTextContent("Live burn: 35% day / 40% wk / 22% mo");

      act(() => {
        vi.advanceTimersByTime(2_100);
      });
      expect(live).not.toHaveTextContent("429 cooldown active");
      expect(live).toHaveTextContent("Live burn: 35% day / 40% wk / 22% mo");
      useQuota.getState().reset();
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("IdeBootstrapPanel", () => {
  it("lists all 7 tools, updates preview & script when toggling tools, and keeps secrets env-only", () => {
    render(<IdeBootstrapPanel />);

    expect(screen.getByText(/7 of 7 selected/)).toBeInTheDocument();
    for (const tool of IDE_TOOL_LIST) {
      expect(screen.getByRole("checkbox", { name: `Include ${tool.name}` })).toBeChecked();
    }

    const scriptBox = screen.getByTestId("bootstrap-script-preview");
    expect(scriptBox.textContent).toContain("TI_API_KEY");
    expect(scriptBox.textContent).toContain(".bak.");
    expect(scriptBox.textContent).toContain(".claude/settings.json");
    expect(scriptBox.textContent).toContain(".config/goose/config.yaml");

    // Switch preview to OpenCode and uncheck Claude Code
    fireEvent.click(screen.getByRole("button", { name: /OpenCode/ }));
    expect(screen.getByRole("region", { name: "OpenCode config preview" })).toHaveTextContent(
      "{env:TI_API_KEY}",
    );

    fireEvent.click(screen.getByRole("checkbox", { name: "Include Claude Code" }));
    expect(screen.getByText(/6 of 7 selected/)).toBeInTheDocument();
    expect(screen.getByTestId("bootstrap-script-preview").textContent).not.toContain(
      ".claude/settings.json",
    );

    // Select all 7 restores it
    fireEvent.click(screen.getByRole("button", { name: "Select all 7" }));
    expect(screen.getByText(/7 of 7 selected/)).toBeInTheDocument();
  });
});

describe("SettingsModal integration for Coding plan and IDE & CLI", () => {
  it("opens Coding plan and IDE & CLI sections cleanly", () => {
    useProjects.getState().setProjects(team.projects);
    const client = fixtureClient(team, { speed: 0, os: "macos" });
    render(<SettingsModal client={client} initial="plan" onClose={() => {}} />);

    expect(screen.getByTestId("coding-plan-panel")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "IDE & CLI" }));
    expect(screen.getByTestId("ide-bootstrap-panel")).toBeInTheDocument();
  });
});
