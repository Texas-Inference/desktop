import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { BoardOpsPanel, formatPct, safeHttpUrl } from "../src/components/BoardOpsPanel";
import type { CoreClient } from "../src/core/client";
import type { BoardSnapshot, MeetingRoomSnapshot } from "../src/core/types.gen";
import { useBoard } from "../src/stores/board";
import { resetStores } from "../src/stores/reset";

function makeSnapshot(overrides: Partial<BoardSnapshot> = {}): BoardSnapshot {
  return {
    root: "/workspace/sample-vault",
    boardDir: "400_Agent Ops/Board",
    meetingsDir: "400_Agent Ops/Meetings",
    updatedAt: "2026-12-13T12:00:00.000Z",
    cards: [
      {
        cardId: "AB-10",
        title: "Core Board Engine",
        fileRel: "400_Agent Ops/Board/AB-10 Core Board Engine.md",
        lane: "Done",
        agent: "Build Engineer",
        kind: "Task",
        review: "Passed",
        needsDecision: false,
        rework: 0,
        pr: "https://github.com/org/repo/pull/10",
        dependsOn: [],
        doneTest: "cargo test -p ti-core passes",
        recentLog: ["2026-12-12: Shipped"],
      },
      {
        cardId: "AB-11",
        title: "Pricing Approval",
        fileRel: "400_Agent Ops/Board/AB-11 Pricing Approval.md",
        lane: "In review",
        agent: "Node Economist",
        kind: "Task",
        review: "Changes requested",
        needsDecision: true,
        rework: 2,
        dependsOn: ["AB-10"],
        doneTest: "Sign off pricing sheet",
        recentLog: ["2026-12-13: Needs pricing call"],
      },
    ],
    edges: [{ from: "AB-10", to: "AB-11" }],
    decisions: [
      {
        cardId: "AB-11",
        title: "Pricing Approval",
        agent: "Node Economist",
        lane: "In review",
        fileRel: "400_Agent Ops/Board/AB-11 Pricing Approval.md",
        summary: "2026-12-13: Needs pricing call",
        doneTest: "Sign off pricing sheet",
        sourceKey: "needs_owner",
      },
    ],
    agents: [
      {
        agent: "Build Engineer",
        totalCards: 3,
        doneCards: 3,
        inProgress: 0,
        passedFirstTry: 3,
        changesRequestedCount: 0,
        totalRework: 0,
        reworkRatePct: 0,
        passRatePct: 100,
        boundSkills: ["ship-card", "deepseek-build"],
        knowledgePaths: ["900_System/agent-team/souls/build-engineer.md"],
        pipStatus: "healthy",
      },
      {
        agent: "Node Economist",
        totalCards: 2,
        doneCards: 0,
        inProgress: 1,
        passedFirstTry: 0,
        changesRequestedCount: 2,
        totalRework: 3,
        reworkRatePct: 50,
        passRatePct: 0,
        boundSkills: ["writing-rules"],
        knowledgePaths: ["900_System/agent-team/souls/node-economist.md"],
        pipStatus: "pip_required",
        pipReason: "Rework rate 50.0% (>= 40%) and 2 cards with changes requested across 2 cards",
      },
    ],
    meetings: [
      {
        roomId: "2026-12-13 pricing-review",
        dirRel: "400_Agent Ops/Meetings/2026-12-13 pricing-review",
        agenda: "Verify unit economics.",
        briefTitle: "Pricing Decision Brief",
        briefContent: "Option A vs Option B?",
        participants: ["Auditor", "Node Economist"],
        views: [
          {
            agent: "Auditor",
            fileRel: "400_Agent Ops/Meetings/2026-12-13 pricing-review/views/auditor.md",
            verdict: "support with changes",
            wordCount: 92,
            excerpt: "Primary sheet matches row 42.",
          },
        ],
        messages: [
          {
            id: "01-auditor-to-node-economist",
            from: "auditor",
            to: "node-economist",
            fileRel:
              "400_Agent Ops/Meetings/2026-12-13 pricing-review/messages/01-auditor-to-node-economist.md",
            excerpt: "Please cite line 42.",
          },
        ],
        messageCount: 1,
        openQuestions: ["Option A vs Option B?"],
      },
    ],
    ...overrides,
  };
}

function makeMockClient(snapshot: BoardSnapshot): CoreClient {
  const createdRoom: MeetingRoomSnapshot = {
    roomId: "2026-12-13 pip-review",
    dirRel: "400_Agent Ops/Meetings/2026-12-13 pip-review",
    agenda: "Address rework drivers.",
    participants: ["Node Economist"],
    views: [],
    messages: [],
    messageCount: 0,
    openQuestions: [],
  };
  return {
    boardGetSnapshot: vi.fn().mockResolvedValue(snapshot),
    boardRecordDecision: vi.fn().mockResolvedValue({
      ...snapshot,
      decisions: [],
    }),
    boardCallMeeting: vi.fn().mockResolvedValue(createdRoom),
    pickFolder: vi.fn().mockResolvedValue("/workspace/sample-vault"),
    openLink: vi.fn().mockResolvedValue(undefined),
  } as unknown as CoreClient;
}

describe("BoardOpsPanel", () => {
  beforeEach(() => {
    resetStores();
    localStorage.clear();
  });

  it("loads a generic workspace, renders 5 Kanban lanes, and filters cards", async () => {
    const snap = makeSnapshot();
    const client = makeMockClient(snap);
    useBoard.getState().setRoot("/workspace/sample-vault");

    render(<BoardOpsPanel client={client} />);

    await waitFor(() => expect(screen.getByText("Core Board Engine")).toBeInTheDocument());
    expect(screen.getByLabelText("Lane Backlog")).toBeInTheDocument();
    expect(screen.getByLabelText("Lane In progress")).toBeInTheDocument();
    expect(screen.getByLabelText("Lane In review")).toBeInTheDocument();
    expect(screen.getByLabelText("Lane Blocked")).toBeInTheDocument();
    expect(screen.getByLabelText("Lane Done")).toBeInTheDocument();
    expect(screen.getByText("rework 2")).toBeInTheDocument();

    fireEvent.change(screen.getByLabelText("Filter by agent"), {
      target: { value: "Build Engineer" },
    });
    expect(screen.getByText("Core Board Engine")).toBeInTheDocument();
    expect(screen.queryByText("Pricing Approval")).not.toBeInTheDocument();
  });

  it("renders the SVG Flow Graph with card nodes and dependency edges", async () => {
    const snap = makeSnapshot();
    const client = makeMockClient(snap);
    useBoard.getState().setRoot("/workspace/sample-vault");

    render(<BoardOpsPanel client={client} />);
    await waitFor(() => expect(screen.getByText("Core Board Engine")).toBeInTheDocument());

    fireEvent.click(screen.getByRole("tab", { name: /Flow Graph/i }));
    const svg = screen.getByRole("img", { name: "Card dependency workflow graph" });
    expect(svg).toBeInTheDocument();
    expect(svg.querySelectorAll("path[marker-end]").length).toBe(1);
    expect(screen.getAllByText("AB-10").length).toBeGreaterThan(0);
    expect(screen.getAllByText("AB-11").length).toBeGreaterThan(0);
  });

  it("renders PIP scorecards and calls a bounded meeting via modal", async () => {
    const snap = makeSnapshot();
    const client = makeMockClient(snap);
    useBoard.getState().setRoot("/workspace/sample-vault");

    render(<BoardOpsPanel client={client} />);
    await waitFor(() => expect(screen.getByText("Core Board Engine")).toBeInTheDocument());

    fireEvent.click(screen.getByRole("tab", { name: /Team & PIP Scorecard/i }));
    expect(screen.getByText("Healthy")).toBeInTheDocument();
    expect(screen.getByText("PIP Required")).toBeInTheDocument();
    expect(screen.getByText("ship-card")).toBeInTheDocument();
    expect(screen.getByText("900_System/agent-team/souls/build-engineer.md")).toBeInTheDocument();

    const [callMeetingBtn] = screen.getAllByRole("button", { name: "Call Bounded Meeting" });
    expect(callMeetingBtn).toBeDefined();
    if (callMeetingBtn) fireEvent.click(callMeetingBtn);
    expect(screen.getByRole("dialog", { name: "Call Bounded Meeting" })).toBeInTheDocument();

    fireEvent.change(screen.getByPlaceholderText("e.g. Pricing model review"), {
      target: { value: "PIP Review" },
    });
    fireEvent.change(
      screen.getByPlaceholderText(
        "State the concrete question, primary sources to verify, and decision needed.",
      ),
      { target: { value: "Address rework drivers." } },
    );
    fireEvent.click(screen.getByRole("button", { name: "Create Bounded Room" }));

    await waitFor(() =>
      expect(client.boardCallMeeting).toHaveBeenCalledWith(
        "/workspace/sample-vault",
        "PIP Review",
        expect.arrayContaining(["Build Engineer", "Node Economist"]),
        "Address rework drivers.",
      ),
    );
  });

  it("records decisions and renders read-only meeting room views", async () => {
    const snap = makeSnapshot();
    const client = makeMockClient(snap);
    useBoard.getState().setRoot("/workspace/sample-vault");

    render(<BoardOpsPanel client={client} />);
    await waitFor(() => expect(screen.getByText("Core Board Engine")).toBeInTheDocument());

    fireEvent.click(screen.getByRole("tab", { name: /Decisions & Meetings/i }));
    expect(screen.getByText("needs_owner")).toBeInTheDocument();
    expect(screen.getByText("Primary sheet matches row 42.")).toBeInTheDocument();
    expect(screen.getByText("Please cite line 42.")).toBeInTheDocument();

    fireEvent.change(screen.getByLabelText("Decision note for AB-11"), {
      target: { value: "Approved option B" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Approve" }));

    await waitFor(() =>
      expect(client.boardRecordDecision).toHaveBeenCalledWith(
        "/workspace/sample-vault",
        "AB-11",
        "Approve",
        "Approved option B",
      ),
    );
  });

  it("rejects unsafe PR URLs and formats non-finite percentages safely", () => {
    expect(safeHttpUrl("javascript:alert(1)")).toBeNull();
    expect(safeHttpUrl("file:///etc/passwd")).toBeNull();
    expect(safeHttpUrl("https://github.com/org/repo/pull/42")).toBe(
      "https://github.com/org/repo/pull/42",
    );
    expect(formatPct(Number.NaN)).toBe("0.0%");
    expect(formatPct(Number.POSITIVE_INFINITY)).toBe("0.0%");
    expect(formatPct(42.5)).toBe("42.5%");
  });

  it("does not retry infinitely when auto-loading a workspace fails", async () => {
    const client = {
      boardGetSnapshot: vi.fn().mockRejectedValue(new Error("Access denied")),
      boardRecordDecision: vi.fn(),
      boardCallMeeting: vi.fn(),
      pickFolder: vi.fn(),
      openLink: vi.fn(),
    } as unknown as CoreClient;
    useBoard.getState().setRoot("/workspace/denied");

    render(<BoardOpsPanel client={client} />);

    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("Access denied"));
    expect(client.boardGetSnapshot).toHaveBeenCalledTimes(1);
  });
});
