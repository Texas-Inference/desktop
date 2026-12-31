// Workflow graph (spec 10.6): agents hold their steps, spawn and sequence edges,
// live status per node, the waiting node lit, click to jump, offline layout.
import { fireEvent, render, screen } from "@testing-library/react";
import { beforeAll, describe, expect, it, vi } from "vitest";
import { GraphView } from "../src/components/GraphView";
import { buildAgents } from "../src/lib/agents";
import { buildGraph, filesByCall, type StepNodeData } from "../src/lib/graph";
import { useApprovals } from "../src/stores/approvals";
import { useChats } from "../src/stores/chats";
import { useEvents } from "../src/stores/events";
import { useUi } from "../src/stores/ui";
import { installFlowMocks } from "./flowMocks";
import { replayInto, team } from "./replay";

const CHAT = "chat_team";

async function graph() {
  await replayInto(team);
  const log = useEvents.getState().logs[CHAT];
  if (!log) throw new Error("no log");
  const agents = buildAgents(log, {
    chatId: CHAT,
    pending: useApprovals.getState().queues[CHAT] ?? [],
    egress: useApprovals.getState().egress.filter((e) => e.chatId === CHAT),
    running: useChats.getState().running[CHAT] ?? false,
    requestedAt: useApprovals.getState().requestedAt,
    settled: useApprovals.getState().settled,
  });
  return buildGraph(agents, filesByCall(log.tools));
}

describe("buildGraph", () => {
  it("has a node for the main agent, each subagent, and the nested sub-subagent", async () => {
    const g = await graph();
    const agents = g.nodes.filter((n) => n.data.kind === "agent").map((n) => n.id);
    expect(agents).toEqual([
      "agent:main",
      "agent:d_api",
      "agent:d_ui",
      "agent:u_del",
      "agent:d_bundle",
    ]);
  });

  it("draws spawn edges from the step that started each subagent", async () => {
    const g = await graph();
    const spawns = g.edges.filter((e) => e.kind === "spawn").map((e) => [e.source, e.target]);
    expect(spawns).toEqual([
      ["step:d_api", "agent:d_api"],
      ["step:d_api", "agent:d_ui"],
      ["step:d_api", "agent:d_bundle"],
      ["step:u_del", "agent:u_del"],
    ]);
    const starter = g.nodes.find((n) => n.id === "step:d_api")?.data as StepNodeData;
    expect(starter.label.verb).toBe("Started 3 subagents");
    expect(starter.agentId).toBe("main");
  });

  it("joins each agent's steps with sequence edges and collapses runs of reads", async () => {
    const g = await graph();
    // Swimlanes: a step sits on its agent's lane instead of inside its box.
    const mainSteps = g.nodes.filter((n) => n.data.kind === "step" && n.lane === "main");
    expect(mainSteps.map((n) => (n.data as StepNodeData).label.verb)).toEqual([
      "Loaded skill",
      "Read 4 files",
      "Created",
      "Started 3 subagents",
      // The lead's reaction to the failed bundle check (founder, 28 Nov).
      "Edited",
      "Ran",
      "Asked you to decide:",
    ]);
    const seq = g.edges.filter((e) => e.kind === "sequence" && e.source.startsWith("step:m_"));
    expect(seq.map((e) => e.target)).toEqual([
      "step:m_read0",
      "step:m_plan",
      "step:d_api",
      "step:m_rebuild",
      "step:m_escalate",
    ]);
    const files = g.nodes.find((n) => n.id === "step:a_write")?.data as StepNodeData;
    expect(files.label.verb).toBe("Changed 2 files");
    expect(files.files).toEqual(["usage.ts", "usage.test.ts"]);
  });

  it("marks exactly one waiting node, the call the approval holds", async () => {
    const g = await graph();
    const waiting = g.nodes.filter(
      (n) => (n.data.kind === "agent" || n.data.kind === "step") && n.data.status === "waiting",
    );
    expect(waiting.map((n) => n.id)).toEqual(["agent:u_del", "step:k_shell"]);
    const step = waiting[1]?.data as StepNodeData;
    // Auto mode: the step waits on a new network host.
    expect(step.pendingApprovalId).toBe("egr_contrast");
    const statuses = Object.fromEntries(
      g.nodes.flatMap((n) => (n.data.kind === "agent" ? [[n.id, n.data.status]] : [])),
    );
    expect(statuses).toMatchObject({
      "agent:d_api": "done",
      "agent:d_bundle": "failed",
      "agent:d_ui": "working",
    });
  });

  it("lays parents out to the left of the subagents they start", async () => {
    const g = await graph();
    const x = (id: string) => g.nodes.find((n) => n.id === id)?.x ?? NaN;
    expect(x("agent:main")).toBeLessThan(x("agent:d_ui"));
    expect(x("agent:d_ui")).toBeLessThan(x("agent:u_del"));
  });
});

describe("GraphView", () => {
  beforeAll(installFlowMocks);

  it("renders every node, lights the waiting node, and jumps to the chat on click", async () => {
    await replayInto(team);
    const { container } = render(<GraphView chatId={CHAT} />);
    expect(screen.getByRole("region", { name: "Workflow graph" })).toBeInTheDocument();
    expect(container.querySelectorAll("[data-node-kind=agent]")).toHaveLength(5);
    const lit = container.querySelectorAll("[data-waiting]");
    expect(lit).toHaveLength(1);
    expect(lit[0]?.getAttribute("data-step-node")).toBe("k_shell");
    expect(lit[0]?.className).toContain("amber-ring");
    expect(lit[0]?.className).toContain("border-amber-line");

    useUi.getState().setChatPane("graph");
    const target = document.createElement("div");
    target.id = "tool-a_test";
    target.scrollIntoView = vi.fn();
    document.body.appendChild(target);
    const node = container.querySelector('[data-step-node="a_test"]');
    fireEvent.click(node as Element);
    expect(useUi.getState().chatPane).toBe("messages");
    expect(useUi.getState().selectedAgent).toBe("d_api");
    expect(target.scrollIntoView).toHaveBeenCalled();
    target.remove();
  });

  it("opens the approval from the waiting node's Review button", async () => {
    await replayInto(team);
    const { container } = render(<GraphView chatId={CHAT} />);
    const lit = container.querySelector("[data-waiting]") as HTMLElement;
    fireEvent.click(lit.querySelector("button") as HTMLElement);
    expect(useUi.getState().focusedApproval).toBe("egr_contrast");
  });
});
