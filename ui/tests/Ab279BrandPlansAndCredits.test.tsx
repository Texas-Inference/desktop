import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ChatHeader } from "../src/components/ChatHeader";
import { CodingPlanPanel } from "../src/components/CodingPlanPanel";
import { PlanCreditsBadge } from "../src/components/PlanCreditsBadge";
import { SettingsModal } from "../src/components/SettingsModal";
import { fixtureClient } from "../src/core/fixtureClient";
import type { AccountPlanSnapshot, ChatMeta } from "../src/core/types.gen";
import { team } from "./replay";
import {
  buildPlanCreditsDisplayModel,
  filterBrandPlans,
  formatPlanCredits,
  formatPlanCreditsCompact,
} from "../src/lib/planCredits";
import { useAccountPlan } from "../src/stores/accountPlan";

afterEach(() => {
  cleanup();
  useAccountPlan.getState().clear();
});

function makeSnapshot(brand: "texas_inference" | "arkadian"): AccountPlanSnapshot {
  const isArk = brand === "arkadian";
  return {
    asOf: "2026-12-31T18:00:00.000Z",
    brand,
    brandDisplayName: isArk ? "Arkadian" : "Texas Inference",
    organization: { name: isArk ? "Arkadian Studio" : "Texas Lab", status: "active" },
    activePlan: {
      slug: isArk ? "ark-pro" : "pro",
      name: isArk ? "Arkadian Pro" : "Pro",
      brand,
      status: "ACTIVE",
      billingIntervalMonths: 1,
      currentPeriodEnd: "2027-01-31T00:00:00.000Z",
      rpm: 60,
      keyRpm: 30,
      concurrencyCap: 4,
      contextCapTokens: 131072,
      maxOutputTokens: 16384,
      monthlyAllowanceCredits: "8000000",
      weeklyAllowanceCredits: "1847575",
      dailyAllowanceCredits: null,
      allowanceText: "8,000,000 plan credits a month",
    },
    planCredits: {
      unit: "plan_credits",
      requestsResumeAt: null,
      weekly: {
        limit: "1847575",
        used: "247575",
        remaining: "1600000",
        requestFloor: "5000",
        resetAt: "2027-01-04T00:00:00.000Z",
        spent: false,
      },
      daily: null,
    },
    plans: [
      {
        slug: "starter",
        name: "Texas Starter",
        description: "Texas Inference coding plan.",
        brand: "texas_inference",
        priceMonthlyUsd: 30,
        billingIntervalMonths: 1,
        monthlyAllowanceCredits: "3000000",
        weeklyAllowanceCredits: "692841",
        dailyAllowanceCredits: null,
        allowanceText: "3,000,000 plan credits a month",
        rpm: 40,
        keyRpm: 20,
        concurrencyCap: 3,
        contextCapTokens: 131072,
        maxOutputTokens: 16384,
        sortOrder: 1,
        isCurrent: false,
      },
      {
        slug: "pro",
        name: "Pro",
        description: "Texas Inference Pro plan.",
        brand: "texas_inference",
        priceMonthlyUsd: 60,
        billingIntervalMonths: 1,
        monthlyAllowanceCredits: "8000000",
        weeklyAllowanceCredits: "1847575",
        dailyAllowanceCredits: null,
        allowanceText: "8,000,000 plan credits a month",
        rpm: 60,
        keyRpm: 30,
        concurrencyCap: 4,
        contextCapTokens: 131072,
        maxOutputTokens: 16384,
        sortOrder: 2,
        isCurrent: !isArk,
      },
      {
        slug: "ark-starter",
        name: "Arkadian Starter",
        description: "Arkadian coding plan.",
        brand: "arkadian",
        priceMonthlyUsd: 30,
        billingIntervalMonths: 1,
        monthlyAllowanceCredits: "3000000",
        weeklyAllowanceCredits: "692841",
        dailyAllowanceCredits: null,
        allowanceText: "3,000,000 plan credits a month",
        rpm: 40,
        keyRpm: 20,
        concurrencyCap: 3,
        contextCapTokens: 131072,
        maxOutputTokens: 16384,
        sortOrder: 1,
        isCurrent: false,
      },
      {
        slug: "ark-pro",
        name: "Arkadian Pro",
        description: "Arkadian Pro coding plan.",
        brand: "arkadian",
        priceMonthlyUsd: 60,
        billingIntervalMonths: 1,
        monthlyAllowanceCredits: "8000000",
        weeklyAllowanceCredits: "1847575",
        dailyAllowanceCredits: null,
        allowanceText: "8,000,000 plan credits a month",
        rpm: 60,
        keyRpm: 30,
        concurrencyCap: 4,
        contextCapTokens: 131072,
        maxOutputTokens: 16384,
        sortOrder: 2,
        isCurrent: isArk,
      },
    ],
  };
}

describe("AB-279 brand plan filtering and plan credits formatting", () => {
  it("filters plans strictly to the active brand and never leaks the other brand", () => {
    const tiSnap = makeSnapshot("texas_inference");
    const tiPlans = filterBrandPlans(tiSnap.brand, tiSnap.plans);
    expect(tiPlans.map((p) => p.slug)).toEqual(["starter", "pro"]);
    expect(tiPlans.every((p) => p.brand === "texas_inference")).toBe(true);

    const arkSnap = makeSnapshot("arkadian");
    const arkPlans = filterBrandPlans(arkSnap.brand, arkSnap.plans);
    expect(arkPlans.map((p) => p.slug)).toEqual(["ark-starter", "ark-pro"]);
    expect(arkPlans.every((p) => p.brand === "arkadian")).toBe(true);
  });

  it("formats usage and allowance strictly in plan credits, never cents", () => {
    const full = formatPlanCredits("1600000");
    const compact = formatPlanCreditsCompact("1600000");
    expect(full).toBe("1,600,000 plan credits");
    expect(compact).toBe("1.6M plan credits");
    expect(full).not.toMatch(/cent|¢|\$/i);
    expect(compact).not.toMatch(/cent|¢|\$/i);

    const badUnitSnap = makeSnapshot("texas_inference");
    badUnitSnap.planCredits.unit = "cents";
    expect(buildPlanCreditsDisplayModel(badUnitSnap)).toBeNull();
  });

  it("renders only active brand plans and plan credits (never cents) in Settings CodingPlanPanel", () => {
    const arkSnap = makeSnapshot("arkadian");
    render(<CodingPlanPanel accountPlan={arkSnap} />);

    const section = screen.getByTestId("account-plan-section");
    expect(section).toHaveAttribute("data-brand", "arkadian");
    expect(screen.getByTestId("brand-plan-badge")).toHaveTextContent("Arkadian");

    const balance = screen.getByTestId("plan-credits-balance");
    expect(balance).toHaveTextContent("1,600,000 plan credits");
    expect(balance).toHaveTextContent("247,575 plan credits used of 1,847,575 plan credits");
    expect(balance).toHaveTextContent("No daily limit");
    expect(balance.textContent).not.toMatch(/cent|¢/i);

    const list = screen.getByTestId("brand-plans-list");
    expect(list).toHaveTextContent("Arkadian Starter");
    expect(list).toHaveTextContent("Arkadian Pro");
    expect(list).not.toHaveTextContent("Texas Starter");
    expect(screen.queryByTestId("brand-plan-card-starter")).toBeNull();
    // Static Texas Inference pacing header must never leak onto an Arkadian account.
    expect(screen.getByTestId("coding-plan-panel")).not.toHaveTextContent(
      "Texas Inference Coding Plan",
    );
  });

  it("ignores activePlan when its brand mismatches the authenticated brand", () => {
    const snap = makeSnapshot("arkadian");
    if (snap.activePlan) {
      snap.activePlan.brand = "texas_inference";
      snap.activePlan.name = "Leaked Texas Plan";
    }
    const model = buildPlanCreditsDisplayModel(snap);
    expect(model).not.toBeNull();
    expect(model?.activePlanName).toBeNull();
    expect(model?.activePlanStatus).toBeNull();
  });

  it("discards stale async account plan responses after clear() via monotonic seq guard", async () => {
    let resolveFirst!: (snap: AccountPlanSnapshot) => void;
    const base = fixtureClient(team, { speed: 0 });
    const delayedClient = {
      ...base,
      getAccountPlan: () =>
        new Promise<AccountPlanSnapshot>((resolve) => {
          resolveFirst = resolve;
        }),
    };

    const pending = useAccountPlan.getState().refresh(delayedClient);
    useAccountPlan.getState().clear();
    resolveFirst(makeSnapshot("texas_inference"));
    await pending;

    expect(useAccountPlan.getState().snapshot).toBeNull();
  });

  it("skips cloud account plan fetch when connected to a local server", async () => {
    const base = fixtureClient(team, { speed: 0 });
    const getAccountPlan = vi.fn(() => Promise.resolve(makeSnapshot("texas_inference")));
    const localClient = {
      ...base,
      appStatus: async () => ({
        ...(await base.appStatus()),
        apiKeySet: true,
        localEndpoint: "http://127.0.0.1:8001/v1",
      }),
      getAccountPlan,
    };

    render(<CodingPlanPanel client={localClient} />);
    await waitFor(() => {
      expect(screen.getByTestId("coding-plan-panel")).toBeInTheDocument();
    });
    expect(getAccountPlan).not.toHaveBeenCalled();
  });

  it("loads live account plan through CoreClient in SettingsModal plan tab", async () => {
    const client = fixtureClient(team, { speed: 0 });
    render(<SettingsModal client={client} initial="plan" onClose={() => {}} />);

    await waitFor(() => {
      expect(screen.getByTestId("account-plan-section")).toBeInTheDocument();
    });
    expect(screen.getByTestId("brand-plan-badge")).toHaveTextContent("Texas Inference");
    expect(screen.getByTestId("plan-credits-balance")).toHaveTextContent("1,600,000 plan credits");
    expect(screen.getByTestId("brand-plans-list")).not.toHaveTextContent("Arkadian");
  });

  it("renders active brand and remaining plan credits in Project Chat header and opens plan settings on click", () => {
    const onOpenPlans = vi.fn();
    const chat: ChatMeta = {
      id: "chat-1",
      projectId: "proj-1",
      title: "Project Chat",
      created: "2026-12-31T00:00:00Z",
      updated: "2026-12-31T00:00:00Z",
      running: false,
      pendingApprovals: 0,
      imported: false,
    };
    const tiSnap = makeSnapshot("texas_inference");

    render(
      <ChatHeader
        chat={chat}
        projectName="My Project"
        running={false}
        panelOpen={true}
        onRename={() => {}}
        onCompact={() => {}}
        onTogglePanel={() => {}}
        planSummary={<PlanCreditsBadge snapshot={tiSnap} onClick={onOpenPlans} />}
      />,
    );

    const badge = screen.getByTestId("plan-credits-badge");
    expect(badge).toHaveAttribute("data-brand", "texas_inference");
    expect(badge).toHaveTextContent("Texas Inference");
    expect(badge).toHaveTextContent("Pro");
    expect(badge).toHaveTextContent("1.6M plan credits left");
    expect(badge.textContent).not.toMatch(/cent|¢|\$/i);

    fireEvent.click(badge);
    expect(onOpenPlans).toHaveBeenCalledTimes(1);
  });
});
