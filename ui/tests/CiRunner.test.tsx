import { fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { SettingsModal } from "../src/components/SettingsModal";
import { fixtureClient } from "../src/core/fixtureClient";
import {
  CI_VCPU_TIERS,
  estimateBuildTime,
  formatDurationMs,
  MAX_RUN_DURATION_MS,
  normalizeRunDurationMs,
  TI_CI_PRICING,
  type CiVcpuTier,
} from "../src/lib/ciRunner";
import { CI_RUNNER_STORAGE_KEY, useCiRunner } from "../src/stores/ciRunner";
import { useProjects } from "../src/stores/projects";
import { resetStores } from "../src/stores/reset";
import { team } from "./replay";

function openCiRunnerSettings() {
  useProjects.getState().setProjects(team.projects);
  const client = fixtureClient(team, { speed: 0, os: "macos" });
  render(<SettingsModal client={client} initial="ci-runner" onClose={() => {}} />);
  return client;
}

function requireDefined<T>(value: T | null | undefined, label: string): T {
  if (value === null || value === undefined) {
    throw new Error(`Expected ${label} to be defined`);
  }
  return value;
}

describe("CI Runner estimator math", () => {
  it("returns null when local run history is empty or has no positive finite samples", () => {
    expect(estimateBuildTime([], 4)).toBeNull();
    expect(
      estimateBuildTime(
        [
          { durationMs: 0, recordedAt: 1 },
          { durationMs: -500, recordedAt: 2 },
          { durationMs: Number.NaN, recordedAt: 3 },
          { durationMs: Number.POSITIVE_INFINITY, recordedAt: 4 },
        ],
        8,
      ),
    ).toBeNull();
  });

  it("scales wall time monotonically across 2, 4, 8, and 16 vCPUs with Amdahl bounds", () => {
    const samples = [
      { durationMs: 120_000, recordedAt: 1 },
      { durationMs: 120_000, recordedAt: 2 },
    ];
    const estimates = CI_VCPU_TIERS.map((tier) =>
      requireDefined(estimateBuildTime(samples, tier), `estimate for ${tier} vCPUs`),
    );

    const e2 = requireDefined(estimates[0], "2 vCPU estimate");
    const e4 = requireDefined(estimates[1], "4 vCPU estimate");
    const e8 = requireDefined(estimates[2], "8 vCPU estimate");
    const e16 = requireDefined(estimates[3], "16 vCPU estimate");

    // Monotonically faster with more vCPUs
    expect(e2.projectedMs).toBeGreaterThan(e4.projectedMs);
    expect(e4.projectedMs).toBeGreaterThan(e8.projectedMs);
    expect(e8.projectedMs).toBeGreaterThan(e16.projectedMs);

    // Amdahl bound: 16 vCPUs cannot exceed theoretical serial floor (4x over 4 vCPUs is impossible)
    expect(e16.projectedMs).toBeGreaterThan(e4.projectedMs * 0.25);
    expect(e16.projectedMs).toBeLessThan(e4.projectedMs * 0.8);

    // Every tier saves time compared to standard GitHub ubuntu-latest
    for (const est of estimates) {
      expect(est.githubUbuntuLatestMs).toBeGreaterThan(est.projectedMs);
      expect(est.timeSavedMs).toBe(est.githubUbuntuLatestMs - est.projectedMs);
      expect(est.speedupVsGithub).toBeGreaterThan(1);
    }
  });

  it("uses median baseline so a single outlier run does not skew projections", () => {
    const samples = [
      { durationMs: 60_000, recordedAt: 1 },
      { durationMs: 62_000, recordedAt: 2 },
      { durationMs: 600_000, recordedAt: 3 },
    ];
    const est = requireDefined(estimateBuildTime(samples, 4), "4 vCPU estimate");
    expect(est.sampleCount).toBe(3);
    expect(est.baselineMs).toBe(62_000);
  });

  it("formats durations cleanly across seconds, minutes, and hours", () => {
    expect(formatDurationMs(400)).toBe("< 1s");
    expect(formatDurationMs(45_000)).toBe("45s");
    expect(formatDurationMs(95_000)).toBe("1m 35s");
    expect(formatDurationMs(120_000)).toBe("2m");
    expect(formatDurationMs(3_665_000)).toBe("1h 1m");
  });

  it("exposes locked TI CI unit pricing constants", () => {
    expect(TI_CI_PRICING.standaloneUsdPer1kVcpuMin).toBe(1.0);
    expect(TI_CI_PRICING.codingPlanUsdPer1kVcpuMin).toBe(0.8);
    expect(TI_CI_PRICING.desktopBonusUsdPer1kVcpuMin).toBe(0.72);
    expect(TI_CI_PRICING.ephemeralExtraUsd).toBe(0);
    expect(TI_CI_PRICING.warmCacheUsdPerGbMonth).toBe(0.2);
  });

  it("clamps huge durations (1.5e308) and floors sub-1ms durations (0.4) safely", () => {
    expect(normalizeRunDurationMs(1.5e308)).toBe(MAX_RUN_DURATION_MS);
    expect(normalizeRunDurationMs(0.4)).toBe(1);

    const hugeEst = requireDefined(
      estimateBuildTime([{ durationMs: 1.5e308, recordedAt: 1 }], 2),
      "huge duration estimate",
    );
    expect(hugeEst.baselineMs).toBe(MAX_RUN_DURATION_MS);
    expect(Number.isFinite(hugeEst.projectedMs)).toBe(true);
    expect(Number.isFinite(hugeEst.githubUbuntuLatestMs)).toBe(true);
    expect(Number.isFinite(hugeEst.timeSavedMs)).toBe(true);
    expect(Number.isFinite(hugeEst.speedupVsGithub)).toBe(true);

    const tinyEst = requireDefined(
      estimateBuildTime([{ durationMs: 0.4, recordedAt: 1 }], 16),
      "sub-1ms estimate",
    );
    expect(tinyEst.baselineMs).toBe(1);
    expect(tinyEst.projectedMs).toBeGreaterThanOrEqual(1);
    expect(Number.isFinite(tinyEst.speedupVsGithub)).toBe(true);
  });
});

describe("CI Runner store persistence", () => {
  beforeEach(() => {
    localStorage.clear();
    resetStores();
  });

  afterEach(() => {
    localStorage.clear();
  });

  it("persists per-workspace config and local run history across store reloads", () => {
    const ws = "/work/acme";
    const store = useCiRunner.getState();
    store.setEnabled(ws, true);
    store.setVcpuTier(ws, 16);
    store.setWarmCacheEnabled(ws, true);
    store.recordLocalRun(ws, 90_000, "pnpm test", 1_700_000_000_000);

    const raw = localStorage.getItem(CI_RUNNER_STORAGE_KEY);
    expect(raw).not.toBeNull();

    // Reset in-memory state and re-hydrate from localStorage
    resetStores();
    useCiRunner.getState().hydrate();
    const restored = useCiRunner.getState().getWorkspace(ws);
    expect(restored.config).toEqual({
      enabled: true,
      vcpuTier: 16,
      warmCacheEnabled: true,
    });
    expect(restored.history).toHaveLength(1);
    expect(restored.history[0]?.durationMs).toBe(90_000);
  });

  it("isolates settings and history between different workspaces", () => {
    const store = useCiRunner.getState();
    store.setEnabled("/work/one", true);
    store.setVcpuTier("/work/one", 8);
    store.recordLocalRun("/work/one", 50_000);

    const other = useCiRunner.getState().getWorkspace("/work/two");
    expect(other.config.enabled).toBe(false);
    expect(other.config.vcpuTier).toBe(4);
    expect(other.config.warmCacheEnabled).toBe(false);
    expect(other.history).toEqual([]);
  });

  it("recovers safely from corrupt localStorage payloads", () => {
    localStorage.setItem(CI_RUNNER_STORAGE_KEY, "{not valid json");
    useCiRunner.getState().hydrate();
    const ws = useCiRunner.getState().getWorkspace("/work/acme");
    expect(ws.config.enabled).toBe(false);
    expect(ws.history).toEqual([]);
  });

  it("clamps huge and sub-1ms durations and guards non-finite recordedAt in store", () => {
    const ws = "/work/bounds";
    const store = useCiRunner.getState();
    store.recordLocalRun(ws, 1.5e308, "huge", Number.NaN);
    store.recordLocalRun(ws, 0.4, "tiny", Number.POSITIVE_INFINITY);

    const history = useCiRunner.getState().getWorkspace(ws).history;
    expect(history).toHaveLength(2);
    expect(history[0]?.durationMs).toBe(MAX_RUN_DURATION_MS);
    expect(Number.isFinite(history[0]?.recordedAt)).toBe(true);
    expect((history[0]?.recordedAt ?? 0) > 0).toBe(true);
    expect(history[1]?.durationMs).toBe(1);
    expect(Number.isFinite(history[1]?.recordedAt)).toBe(true);
  });

  it("ignores reserved prototype keys in persisted JSON and store mutators", () => {
    localStorage.setItem(
      CI_RUNNER_STORAGE_KEY,
      '{"__proto__":{"config":{"enabled":true,"vcpuTier":16,"warmCacheEnabled":true},"history":[]},"constructor":{"config":{"enabled":true,"vcpuTier":8,"warmCacheEnabled":false},"history":[]},"/work/safe":{"config":{"enabled":true,"vcpuTier":8,"warmCacheEnabled":false},"history":[]}}',
    );
    useCiRunner.getState().hydrate();

    const state = useCiRunner.getState();
    expect(Object.prototype.hasOwnProperty.call(state.workspaces, "__proto__")).toBe(false);
    expect(Object.prototype.hasOwnProperty.call(state.workspaces, "constructor")).toBe(false);
    expect(state.getWorkspace("/work/safe").config.enabled).toBe(true);
    expect(state.getWorkspace("__proto__").config.enabled).toBe(false);
    expect(state.getWorkspace("constructor").config.enabled).toBe(false);

    state.setEnabled("__proto__", true);
    state.setVcpuTier("prototype", 16);
    state.recordLocalRun("constructor", 5000);
    expect(
      Object.prototype.hasOwnProperty.call(useCiRunner.getState().workspaces, "__proto__"),
    ).toBe(false);
    expect(
      Object.prototype.hasOwnProperty.call(useCiRunner.getState().workspaces, "prototype"),
    ).toBe(false);
    expect(
      Object.prototype.hasOwnProperty.call(useCiRunner.getState().workspaces, "constructor"),
    ).toBe(false);
  });
});

describe("Settings -> CI Runner UI", () => {
  beforeEach(() => {
    localStorage.clear();
    resetStores();
  });

  afterEach(() => {
    localStorage.clear();
  });

  it("renders inside Settings navigation as CI Runner and supports toggling ti-ci, vCPU tiers, and warm NVMe cache", () => {
    openCiRunnerSettings();

    const nav = screen.getByRole("navigation", { name: "Settings sections" });
    const navButton = within(nav).getByRole("button", { name: "CI Runner" });
    expect(navButton).toHaveAttribute("aria-current", "page");

    const panel = screen.getByTestId("ci-runner-panel");
    expect(within(panel).getByText("1,000 free vCPU-min")).toBeInTheDocument();
    expect(within(panel).getByText(/\$1\.25 \/ 1k overage/)).toBeInTheDocument();
    expect(within(panel).getByText("3,000 free vCPU-min")).toBeInTheDocument();
    expect(within(panel).getByText(/\$1\.00 \/ 1k overage/)).toBeInTheDocument();
    expect(within(panel).getByText("10,000 free vCPU-min")).toBeInTheDocument();
    expect(within(panel).getByText(/\$0\.30 \/ 1k overage/)).toBeInTheDocument();
    expect(within(panel).queryByText(/Desktop \+10% bonus/i)).toBeNull();
    expect(within(panel).queryByText(/Standalone/i)).toBeNull();
    expect(
      within(panel).getByRole("meter", { name: "Monthly CI allowance and spend" }),
    ).toBeInTheDocument();
    expect(
      within(panel).getByText(
        "Ephemeral storage is the default ($0 extra, purged after every run).",
      ),
    ).toBeInTheDocument();
    expect(within(panel).getByText(/\$0\.20\/GB-mo/)).toBeInTheDocument();
    expect(within(panel).getByText(/post-quantum encryption/i)).toBeInTheDocument();

    // Enable ti-ci toggle
    const enableToggle = within(panel).getByRole("switch", {
      name: /Enable Texas Inference CI/i,
    });
    expect(enableToggle).toHaveAttribute("aria-checked", "false");
    fireEvent.click(enableToggle);
    expect(enableToggle).toHaveAttribute("aria-checked", "true");

    // Select 8 vCPUs tier
    const tierGroup = within(panel).getByRole("radiogroup", { name: "vCPU tier" });
    for (const tier of [2, 4, 8, 16] as CiVcpuTier[]) {
      expect(
        within(tierGroup).getByRole("radio", { name: new RegExp(`^${tier} vCPUs`) }),
      ).toBeInTheDocument();
    }
    const tier8 = within(tierGroup).getByRole("radio", { name: /^8 vCPUs/ });
    fireEvent.click(tier8);
    expect(tier8).toHaveAttribute("aria-checked", "true");

    // Warm NVMe cache toggle defaults to off (ephemeral) and can be opted in
    const cacheToggle = within(panel).getByRole("switch", { name: /Warm NVMe cache/i });
    expect(cacheToggle).toHaveAttribute("aria-checked", "false");
    fireEvent.click(cacheToggle);
    expect(cacheToggle).toHaveAttribute("aria-checked", "true");

    // Verify persisted to store for active project root
    const activeProject = requireDefined(team.projects[0], "first project");
    const saved = useCiRunner.getState().getWorkspace(activeProject.root);
    expect(saved.config).toEqual({
      enabled: true,
      vcpuTier: 8,
      warmCacheEnabled: true,
    });
  });

  it("shows empty state when workspace has no local run history", () => {
    openCiRunnerSettings();
    const panel = screen.getByTestId("ci-runner-panel");
    expect(within(panel).getByText("No local run history yet")).toBeInTheDocument();
  });

  it("projects build wall time and time saved vs GitHub ubuntu-latest when history exists", () => {
    const activeProject = requireDefined(team.projects[0], "first project");
    useCiRunner.getState().recordLocalRun(activeProject.root, 180_000, "pnpm test");
    useCiRunner.getState().recordLocalRun(activeProject.root, 190_000, "pnpm test");

    openCiRunnerSettings();
    const panel = screen.getByTestId("ci-runner-panel");

    expect(within(panel).queryByText("No local run history yet")).toBeNull();
    const estimator = within(panel).getByTestId("ci-runner-estimator");
    expect(within(estimator).getByText("Saved vs GitHub ubuntu-latest")).toBeInTheDocument();

    const est4 = requireDefined(
      estimateBuildTime(useCiRunner.getState().getWorkspace(activeProject.root).history, 4),
      "4 vCPU estimate",
    );
    expect(within(estimator).getByTestId("projected-wall-time")).toHaveTextContent(
      formatDurationMs(est4.projectedMs),
    );
    expect(within(estimator).getByTestId("time-saved-vs-github")).toHaveTextContent(
      formatDurationMs(est4.timeSavedMs),
    );

    // Switching to 16 vCPUs updates projected wall time and time saved
    const tier16 = within(panel).getByRole("radio", { name: /^16 vCPUs/ });
    fireEvent.click(tier16);
    const est16 = requireDefined(
      estimateBuildTime(useCiRunner.getState().getWorkspace(activeProject.root).history, 16),
      "16 vCPU estimate",
    );
    expect(within(estimator).getByTestId("projected-wall-time")).toHaveTextContent(
      formatDurationMs(est16.projectedMs),
    );
    expect(within(estimator).getByTestId("time-saved-vs-github")).toHaveTextContent(
      formatDurationMs(est16.timeSavedMs),
    );
  });

  it("follows house writing rules across all rendered CI Runner copy", () => {
    const activeProject = requireDefined(team.projects[0], "first project");
    useCiRunner.getState().recordLocalRun(activeProject.root, 120_000, "pnpm test");
    openCiRunnerSettings();

    const text = screen.getByTestId("ci-runner-panel").textContent ?? "";
    expect(text).not.toMatch(/[—–;]/);
    expect(text).not.toMatch(
      /\b(box|boxes|sealed|against|actual|actually|real|genuine|robust|leverage|celesto)\b/i,
    );
  });

  it("switches settings and run history independently when changing projects", () => {
    const first = requireDefined(team.projects[0], "first project");
    const second = requireDefined(team.projects[1], "second project");
    useCiRunner.getState().setEnabled(first.root, true);
    useCiRunner.getState().setVcpuTier(first.root, 16);
    useCiRunner.getState().recordLocalRun(first.root, 120_000, "cargo test");

    openCiRunnerSettings();
    const panel = screen.getByTestId("ci-runner-panel");
    expect(
      within(panel).getByRole("switch", { name: /Enable Texas Inference CI/i }),
    ).toHaveAttribute("aria-checked", "true");
    expect(within(panel).queryByText("No local run history yet")).toBeNull();

    // Switch to second project via ProjectPicker
    const picker = within(panel).getByLabelText("Project");
    fireEvent.change(picker, { target: { value: second.id } });
    expect(
      within(panel).getByRole("switch", { name: /Enable Texas Inference CI/i }),
    ).toHaveAttribute("aria-checked", "false");
    expect(within(panel).getByText("No local run history yet")).toBeInTheDocument();
  });

  it("supports WAI-ARIA arrow key navigation across the vCPU radiogroup", () => {
    openCiRunnerSettings();
    const panel = screen.getByTestId("ci-runner-panel");
    const tierGroup = within(panel).getByRole("radiogroup", { name: "vCPU tier" });

    const r2 = within(tierGroup).getByRole("radio", { name: /^2 vCPUs/ });
    const r4 = within(tierGroup).getByRole("radio", { name: /^4 vCPUs/ });
    const r8 = within(tierGroup).getByRole("radio", { name: /^8 vCPUs/ });
    const r16 = within(tierGroup).getByRole("radio", { name: /^16 vCPUs/ });

    // Default is 4 vCPUs with roving tabIndex
    expect(r4).toHaveAttribute("aria-checked", "true");
    expect(r4).toHaveAttribute("tabindex", "0");
    expect(r8).toHaveAttribute("tabindex", "-1");

    // ArrowRight moves 4 -> 8
    fireEvent.keyDown(r4, { key: "ArrowRight" });
    expect(r8).toHaveAttribute("aria-checked", "true");
    expect(r8).toHaveFocus();

    // ArrowDown moves 8 -> 16
    fireEvent.keyDown(r8, { key: "ArrowDown" });
    expect(r16).toHaveAttribute("aria-checked", "true");
    expect(r16).toHaveFocus();

    // ArrowRight wraps 16 -> 2
    fireEvent.keyDown(r16, { key: "ArrowRight" });
    expect(r2).toHaveAttribute("aria-checked", "true");
    expect(r2).toHaveFocus();

    // ArrowLeft wraps 2 -> 16
    fireEvent.keyDown(r2, { key: "ArrowLeft" });
    expect(r16).toHaveAttribute("aria-checked", "true");
    expect(r16).toHaveFocus();

    // ArrowUp moves 16 -> 8
    fireEvent.keyDown(r16, { key: "ArrowUp" });
    expect(r8).toHaveAttribute("aria-checked", "true");
    expect(r8).toHaveFocus();
  });
});
