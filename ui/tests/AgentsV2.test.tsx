// Agents tab v2 (spec 10.6): roster states, time in state, plain-words actions,
// per-agent steps, files, approvals, tokens, the team header, and Needs you.
import { fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ChatAgents } from "../src/components/AgentsPanel";
import { buildAgents, summarizeTeam, type AgentContext } from "../src/lib/agents";
import { useApprovals } from "../src/stores/approvals";
import { useChats } from "../src/stores/chats";
import { useEvents } from "../src/stores/events";
import { useUi } from "../src/stores/ui";
import { replayInto, team } from "./replay";

const CHAT = "chat_team";

async function teamRun() {
  await replayInto(team);
  const log = useEvents.getState().logs[CHAT];
  if (!log) throw new Error("no log");
  const a = useApprovals.getState();
  const c = useChats.getState();
  const ctx: AgentContext = {
    chatId: CHAT,
    pending: a.queues[CHAT] ?? [],
    egress: a.egress.filter((e) => e.chatId === CHAT),
    escalations: a.escalations.filter((e) => e.chatId === CHAT).map((e) => e.escalation),
    running: c.running[CHAT] ?? false,
    requestedAt: a.requestedAt,
    settled: a.settled,
    usage: c.usage[CHAT],
    turnStartedAt: c.turnStartedAt[CHAT],
    lastStop: c.lastStop[CHAT],
  };
  return { log, ctx, agents: buildAgents(log, ctx) };
}

describe("buildAgents v2 on a team run", () => {
  it("nests two parallel subagents and a sub-subagent under their parents", async () => {
    const { agents } = await teamRun();
    expect(agents.map((a) => [a.id, a.depth, a.parentId])).toEqual([
      ["main", 0, null],
      ["d_api", 1, "main"],
      ["d_ui", 1, "main"],
      ["u_del", 2, "d_ui"],
      ["d_bundle", 1, "main"],
    ]);
  });

  it("gives each agent a live state and the time it entered it", async () => {
    const { agents } = await teamRun();
    const by = Object.fromEntries(agents.map((a) => [a.id, a]));
    expect(agents.map((a) => a.status)).toEqual([
      "working",
      "done",
      "working",
      "waiting",
      "failed",
    ]);
    // Auto mode (founder, 28 Nov): the sub-subagent now waits on a new network host, not a card.
    const requested = useApprovals.getState().egress.find((e) => e.requestId === "egr_contrast");
    expect(by.u_del?.since).toBe(requested?.at);
    expect(by.u_del?.pendingApprovalId).toBe("egr_contrast");
    expect(by.d_api?.since).toBe(by.d_api?.endedAt);
    expect(by.main?.since).toBe(useChats.getState().turnStartedAt[CHAT]);
  });

  it("says what each agent is doing in plain words", async () => {
    const { agents } = await teamRun();
    const by = Object.fromEntries(agents.map((a) => [a.id, a.action]));
    expect(by.main).toEqual({ verb: "Waiting on 1 subagent" });
    expect(by.u_del).toEqual({
      verb: "Asks for network access to",
      target: "registry.npmjs.org",
    });
    expect(by.d_ui).toMatchObject({ verb: "Editing", target: "src/pages/usage.astro" });
    expect(by.d_api?.verb).toBe("Finished:");
    expect(by.d_bundle?.stat).toMatch(/^Bundle 31 kB over budget/);
  });

  it("keeps a step timeline, files, approvals, and tokens per agent", async () => {
    const { agents } = await teamRun();
    const by = Object.fromEntries(agents.map((a) => [a.id, a]));
    const main = by.main;
    expect(main?.steps.map((s) => s.label.verb)).toContain("Read 4 files");
    expect(main?.tokens).toEqual({ used: 75100, size: 128000 });
    expect(by.d_api?.tokens).toBeNull();
    expect(by.d_api?.files).toEqual(["src/api/usage.ts", "tests/usage.test.ts"]);
    // Auto mode: the test command is approved by policy, not by the user.
    expect(by.d_api?.approvals.find((x) => x.toolCallId === "a_test")).toMatchObject({
      state: "allowed",
      by: "policy",
    });
    const waitingStep = by.u_del?.steps.find((s) => s.waiting);
    expect(waitingStep?.ids).toEqual(["k_shell"]);
    expect(by.u_del?.approvals).toContainEqual(
      expect.objectContaining({ state: "pending", approvalId: "egr_contrast" }),
    );
  });

  it("counts the team by state", async () => {
    const { agents, ctx } = await teamRun();
    expect(summarizeTeam(agents, ctx.running)).toMatchObject({
      total: 5,
      working: 2,
      waiting: 1,
      idle: 0,
      done: 1,
      failed: 1,
      endedAt: null,
    });
  });
});

describe("Agents tab v2", () => {
  it("shows the team header with the right counts", async () => {
    await replayInto(team);
    render(<ChatAgents chatId={CHAT} />);
    const header = screen.getByRole("region", { name: "Team" });
    expect(within(header).getByTestId("team-total")).toHaveTextContent("5 agents");
    expect(within(header).getByTestId("team-waiting")).toHaveTextContent("1");
    expect(within(header).getByTestId("team-working")).toHaveTextContent("2");
    expect(within(header).getByTestId("team-failed")).toHaveTextContent("1");
    expect(within(header).getByTestId("team-elapsed").textContent).toMatch(/^\dm \d\ds$/);
  });

  it("surfaces waiting agents first, one click from their approval", async () => {
    await replayInto(team);
    render(<ChatAgents chatId={CHAT} />);
    const needs = screen.getByRole("region", { name: "Needs you" });
    expect(needs).toHaveTextContent("Check the chart colors meet WCAG AA contrast");
    // Needs you comes before the roster.
    const list = screen.getByRole("list", { name: "Agents" });
    expect(needs.compareDocumentPosition(list) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    fireEvent.click(within(needs).getByRole("button", { name: /Review/ }));
    expect(useUi.getState().focusedApproval).toBe("egr_contrast");
  });

  it("uses amber only for the waiting agent", async () => {
    await replayInto(team);
    render(<ChatAgents chatId={CHAT} />);
    const rows = screen.getAllByRole("button").filter((b) => b.hasAttribute("data-agent"));
    const amber = rows.filter((r) => r.innerHTML.includes("text-amber"));
    expect(amber.map((r) => r.getAttribute("data-agent"))).toEqual(["u_del"]);
  });

  it("opens the waiting agent's details by default and focuses the chat on a clicked agent", async () => {
    await replayInto(team);
    const target = document.createElement("div");
    target.id = "agent-d_api";
    target.scrollIntoView = vi.fn();
    document.body.appendChild(target);
    render(<ChatAgents chatId={CHAT} />);
    expect(screen.getByTestId("details-u_del")).toHaveTextContent("registry.npmjs.org");
    fireEvent.click(screen.getByRole("button", { name: /Build the usage API route/ }));
    expect(useUi.getState().selectedAgent).toBe("d_api");
    expect(target.scrollIntoView).toHaveBeenCalled();
    const details = screen.getByTestId("details-d_api");
    expect(details).toHaveTextContent("usage.test.ts");
    expect(details).toHaveTextContent("auto-approved by policy");
    target.remove();
  });
});
