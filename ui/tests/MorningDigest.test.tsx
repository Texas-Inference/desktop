import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { MorningDigestView } from "../src/components/ExecutiveDesk";
import { MarketingCoordinatorPanel } from "../src/components/MarketingCoordinatorPanel";
import { fixtureClient } from "../src/core/fixtureClient";
import type { MorningDigest } from "../src/core/types.gen";
import { sanitizeFeedbackText, stageShipReceiptDraft } from "../src/lib/marketingCoordinator";

const DAY_MS = 24 * 60 * 60 * 1000;

describe("MorningDigestView and Build-in-Public Feedback Bridge (RFC-1 L5)", () => {
  it("renders all 5 Morning Digest cards cleanly", () => {
    const t0 = 1_700_000_000_000;
    const digest: MorningDigest = {
      date: "2026-12-13",
      generatedAt: "2026-12-13T08:00:00Z",
      verifiedShips: [
        {
          projectId: "proj-1",
          itemId: "ticket-42",
          title: "Verified ship ticket-42",
          commitSha: "abcdef123456",
          summary: "Passed adversarial gate and verification at commit abcdef123456.",
          completedAtMs: t0,
        },
      ],
      blockedEscalations: [
        {
          projectId: "proj-1",
          itemId: "ticket-99",
          stage: "build",
          reason: "ESCALATED: missing fixture checksum",
          escalatedAtMs: t0,
        },
      ],
      quota: {
        billingMode: "coding_plan",
        unbudgetedSpendUsdCents: 0,
        frontierSlotsMax: 2,
        localSlotsMax: 2,
        dailyPct: 42,
        weeklyPct: 31,
        monthlyPct: 18,
        curve24h: Array.from({ length: 24 }, (_, hourUtc) => ({
          hourUtc,
          frontierStages: hourUtc === 2 ? 3 : 0,
          localStages: hourUtc === 4 ? 2 : 0,
          throttled429: hourUtc === 5 ? 1 : 0,
        })),
      },
      probationDecisions: [
        {
          id: "prob-1",
          kind: "loop_rule",
          target: "global",
          ruleText: "Run cargo clippy before marking ready.",
          status: "probation",
          createdAtMs: t0,
          updatedAtMs: t0,
          invocations: 3,
          catches: 1,
          falsePositives: 0,
          quotaDeltaPct: -2,
          regressions: 0,
        },
      ],
      shipReceiptDrafts: [
        {
          id: "receipt-proj-1-ticket-42",
          projectId: "proj-1",
          commitSha: "abcdef123456",
          hook: "Shipped ticket-42 (abcdef123456) after automated audit and verification.",
          body: "Passed adversarial gate and verification at commit abcdef123456.",
          status: "pending_review",
        },
      ],
      narrative:
        "Morning digest for 2026-12-13: 1 verified ship(s), 1 blocked escalation(s), 1 probation rule(s), and 1 pending ship-receipt draft(s).",
    };

    render(<MorningDigestView initialDigest={digest} nowMs={t0 + 2 * DAY_MS} />);

    expect(screen.getByLabelText("Verified Ships")).toBeTruthy();
    expect(screen.getByLabelText("Blocked Escalations")).toBeTruthy();
    expect(screen.getByLabelText("24h Quota Curve")).toBeTruthy();
    expect(screen.getByLabelText("Probation Decisions")).toBeTruthy();
    expect(screen.getByLabelText("Ship-Receipt Drafts")).toBeTruthy();

    expect(screen.getByText("Verified ship ticket-42")).toBeTruthy();
    expect(screen.getByText("abcdef123456")).toBeTruthy();
    expect(screen.getByText("ESCALATED: missing fixture checksum")).toBeTruthy();
    expect(screen.getByText("$0.00 unbudgeted spend · coding_plan")).toBeTruthy();
    expect(screen.getByText("pending_review")).toBeTruthy();
  });

  it("stages verified ship receipts strictly as pending_review via runNoSlopQualityGate", () => {
    const clean = stageShipReceiptDraft({
      id: "ship-1",
      projectId: "proj-1",
      title: "Quota Governor L1",
      commitSha: "abcdef1234567890",
      summary: "Sleeps cleanly on HTTP 429 and routes local tasks to Ollama.",
    });
    expect(clean.qualityReport.passed).toBe(true);
    expect(clean.status).toBe("pending_review");
    expect(clean.approvedAt).toBeUndefined();

    const sloppy = stageShipReceiptDraft({
      id: "ship-2",
      projectId: "proj-1",
      title: "Supercharge game-changer",
      summary: "Unlock the power of fast builds.",
    });
    expect(sloppy.qualityReport.passed).toBe(false);
    expect(sloppy.status).toBe("draft");

    // L7: long title (>200 chars) MUST be truncated so X single post stays <= 280 chars.
    const longTitle = stageShipReceiptDraft({
      id: "ship-3",
      projectId: "proj-1",
      title: "A".repeat(260),
      commitSha: "abcdef123456",
      summary: "Passed automated verification checks cleanly across all workspaces.",
    });
    expect(longTitle.qualityReport.charCount).toBeLessThanOrEqual(280);
    expect(longTitle.qualityReport.passed).toBe(true);
    expect(longTitle.status).toBe("pending_review");
  });

  it("sanitizes pasted community X replies and enqueues scoped Audit tickets", async () => {
    expect(
      sanitizeFeedbackText("Fix\u202E \u200B\u{E0041}\u{E0042}\u{1D173}the\n\tloop\r\nqueue"),
    ).toBe("Fix the loop queue");

    const client = fixtureClient({
      description: "L5 feedback bridge test",
      activeChatId: "",
      projects: [],
      chats: [],
      trees: {},
      files: {},
      snapshots: {},
      steps: [],
    });
    render(
      <MarketingCoordinatorPanel
        client={client}
        initialProjects={[
          {
            id: "proj-1",
            name: "Texas Inference Desktop",
            path: "/repo/desktop",
            brandVoice: "Direct",
            recentShippedItems: ["Shipped L4 probation protocol"],
          },
        ]}
        verifiedShips={[
          {
            id: "ship-1",
            projectId: "proj-1",
            title: "Read-only adversarial gate",
            commitSha: "193338c",
            summary: "Blocks auditor writes even under auto mode.",
          },
        ]}
      />,
    );

    expect(screen.getByLabelText("Verified ship-receipt drafts")).toBeTruthy();
    expect(screen.getByText("pending_review")).toBeTruthy();

    const textarea = screen.getByLabelText("Paste community X reply");
    fireEvent.change(textarea, {
      target: { value: "Bug:\u202E retry timer\nresets early on 429" },
    });
    fireEvent.click(screen.getByText("Queue as Audit ticket"));

    await waitFor(() => {
      expect(screen.getByText(/Queued loop-/)).toBeTruthy();
    });

    const enqueueCall = client.calls?.find((c) => c.command === "loop_enqueue");
    expect(enqueueCall).toBeTruthy();
    expect(enqueueCall?.args[0]).toBe("proj-1");
    expect(enqueueCall?.args[2]).toBe("Bug: retry timer resets early on 429");
    expect(enqueueCall?.args[3]).toBe("Audit");
    expect(enqueueCall?.args[4]).toBe("community_reply");
  });
});
