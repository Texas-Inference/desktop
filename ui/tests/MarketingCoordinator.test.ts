import { describe, expect, it } from "vitest";
import {
  approveDraft,
  canApproveDraft,
  coordinateCrossProjectBrief,
  DEFAULT_PROJECT_FOLDERS,
  DEFAULT_TREND_SIGNALS,
  formatDraftText,
  MARKETING_ROLE_META,
  rejectDraft,
  reviseDraft,
  runNoSlopQualityGate,
  X_SINGLE_POST_LIMIT,
  type ProjectFolder,
  type TrendSignal,
} from "../src/lib/marketingCoordinator";

function must<T>(value: T | undefined, label = "value"): T {
  if (value === undefined) throw new Error(`Expected ${label} to be defined`);
  return value;
}

describe("runNoSlopQualityGate", () => {
  it("passes clean, concrete prose with score 100", () => {
    const report = runNoSlopQualityGate(
      "Texas Inference cut KV transfer latency by 38% on local benches. Every post waits for human approval.",
      { channel: "x" },
    );
    expect(report.passed).toBe(true);
    expect(report.score).toBe(100);
    expect(report.issues).toEqual([]);
  });

  it("flags em dashes, en dashes, and semicolons", () => {
    const report = runNoSlopQualityGate(
      "We shipped a new build — faster than before – and it works; try it locally.",
    );
    expect(report.passed).toBe(false);
    expect(report.issues.map((i) => i.code)).toEqual(["em_dash", "en_dash", "semicolon"]);
    expect(report.score).toBe(40);
  });

  it("flags banned AI-slop phrases case-insensitively without double-counting unlock", () => {
    const report = runNoSlopQualityGate(
      "In today's fast-paced world, let's DELVE into a Game-Changer that will supercharge and unlock the power of your stack.",
    );
    expect(report.passed).toBe(false);
    const matches = report.issues
      .filter((i) => i.code === "banned_phrase")
      .map((i) => i.match?.toLowerCase());
    expect(matches).toEqual([
      "in today's fast-paced",
      "unlock the power",
      "game-changer",
      "supercharge",
      "delve",
    ]);
    expect(report.score).toBe(0);
  });

  it("flags standalone unlock as a banned phrase", () => {
    const report = runNoSlopQualityGate("This workflow helps you unlock faster builds.");
    expect(report.passed).toBe(false);
    expect(report.issues).toHaveLength(1);
    expect(report.issues[0]?.code).toBe("banned_phrase");
  });

  it("flags X character-limit overflow for single X posts unless marked thread", () => {
    const longText = "A".repeat(X_SINGLE_POST_LIMIT + 12);
    const single = runNoSlopQualityGate(longText, { channel: "x", isThread: false });
    expect(single.passed).toBe(false);
    expect(single.issues.some((i) => i.code === "x_char_limit")).toBe(true);

    const thread = runNoSlopQualityGate(longText, { channel: "x", isThread: true });
    expect(thread.passed).toBe(true);
    expect(thread.issues).toEqual([]);

    const linkedIn = runNoSlopQualityGate(longText, { channel: "linkedin" });
    expect(linkedIn.passed).toBe(true);
  });

  it("fails empty or whitespace-only drafts", () => {
    const report = runNoSlopQualityGate("   \n  ");
    expect(report.passed).toBe(false);
    expect(report.score).toBe(0);
    expect(report.issues[0]?.code).toBe("empty_draft");
  });
});

describe("coordinateCrossProjectBrief", () => {
  it("synthesizes X and LinkedIn drafts across all enabled project folders in pending_review", () => {
    const brief = coordinateCrossProjectBrief(DEFAULT_PROJECT_FOLDERS, DEFAULT_TREND_SIGNALS);

    expect(brief.activeProjects).toHaveLength(3);
    expect(brief.drafts).toHaveLength(6);
    expect(brief.blockedCount).toBe(0);
    expect(brief.pendingReviewCount).toBe(6);

    for (const draft of brief.drafts) {
      expect(draft.status).toBe("pending_review");
      expect(draft.qualityReport.passed).toBe(true);
      expect(draft.sourceRefs.length).toBeGreaterThan(0);
      if (draft.channel === "x") {
        expect(formatDraftText(draft).length).toBeLessThanOrEqual(X_SINGLE_POST_LIMIT);
      }
    }

    expect(brief.pipeline.map((p) => p.role)).toEqual(MARKETING_ROLE_META.map((m) => m.role));
    expect(brief.pipeline.find((p) => p.role === "staging-queue")?.state).toBe("waiting_human");
  });

  it("skips disabled project folders and supports reply signals", () => {
    const first = must(DEFAULT_PROJECT_FOLDERS[0], "first project");
    const second = must(DEFAULT_PROJECT_FOLDERS[1], "second project");
    const projects: ProjectFolder[] = [
      { ...first, enabled: true },
      { ...second, enabled: false },
    ];
    const signals: TrendSignal[] = [
      ...DEFAULT_TREND_SIGNALS,
      {
        id: "sig-reply",
        topic: "Local approval gates",
        summary: "Teams want deterministic local checks before publishing.",
        channelHint: "reply",
      },
    ];

    const brief = coordinateCrossProjectBrief(projects, signals);
    expect(brief.activeProjects).toHaveLength(1);
    expect(brief.drafts.map((d) => d.channel)).toEqual(["x", "linkedin", "reply"]);
    expect(brief.drafts.every((d) => d.projectId === "texas-inference")).toBe(true);
  });

  it("blocks drafts containing slop in source milestones from entering pending_review", () => {
    const sloppyProject: ProjectFolder = {
      id: "slop-test",
      name: "Slop Test",
      path: "~/Desktop/slop-test",
      brandVoice: "Direct.",
      recentShippedItems: ["Shipped a game-changer — with semicolons; everywhere"],
      enabled: true,
    };
    const brief = coordinateCrossProjectBrief([sloppyProject], []);
    expect(brief.blockedCount).toBe(2);
    expect(brief.pendingReviewCount).toBe(0);
    for (const draft of brief.drafts) {
      expect(draft.qualityReport.passed).toBe(false);
      expect(draft.status).toBe("draft");
      expect(canApproveDraft(draft)).toBe(false);
    }
    expect(brief.pipeline.find((p) => p.role === "quality-gate")?.state).toBe("blocked");
  });
});

describe("draft state transitions", () => {
  it("approves a passing draft and records timestamp", () => {
    const project = must(DEFAULT_PROJECT_FOLDERS[0], "project");
    const brief = coordinateCrossProjectBrief([project], DEFAULT_TREND_SIGNALS);
    const xDraft = must(brief.drafts[0], "xDraft");
    const approved = approveDraft(xDraft, "2026-12-10T03:00:00.000Z");

    expect(approved.status).toBe("approved");
    expect(approved.approvedAt).toBe("2026-12-10T03:00:00.000Z");
    expect(xDraft.status).toBe("pending_review");
  });

  it("refuses to approve a draft that failed the quality gate until revised clean", () => {
    const project = must(DEFAULT_PROJECT_FOLDERS[0], "project");
    const brief = coordinateCrossProjectBrief([project], DEFAULT_TREND_SIGNALS);
    const draft = must(brief.drafts[0], "draft");

    const degraded = reviseDraft(draft, {
      hook: "Texas Inference — a true game-changer",
      body: "Let's delve into local models; fast.",
    });

    expect(degraded.qualityReport.passed).toBe(false);
    expect(degraded.status).toBe("draft");
    expect(canApproveDraft(degraded)).toBe(false);
    expect(() => approveDraft(degraded)).toThrow(/No-Slop Quality Gate/);

    const fixed = reviseDraft(degraded, {
      hook: "Texas Inference shipped local approval gates.",
      body: "Every draft passes deterministic checks before review.",
    });

    expect(fixed.qualityReport.passed).toBe(true);
    expect(fixed.status).toBe("pending_review");
    expect(canApproveDraft(fixed)).toBe(true);

    const approved = approveDraft(fixed, "2026-12-10T03:05:00.000Z");
    expect(approved.status).toBe("approved");
  });

  it("rejects a draft with an optional reason", () => {
    const project = must(DEFAULT_PROJECT_FOLDERS[0], "project");
    const brief = coordinateCrossProjectBrief([project], DEFAULT_TREND_SIGNALS);
    const rejected = rejectDraft(must(brief.drafts[0], "draft"), "Save for Friday launch");

    expect(rejected.status).toBe("rejected");
    expect(rejected.rejectionReason).toBe("Save for Friday launch");
    expect(rejected.approvedAt).toBeUndefined();
  });
});
