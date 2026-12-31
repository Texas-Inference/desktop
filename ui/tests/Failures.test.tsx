// Founder, 28 Nov: failures report back, the lead solves them itself, and it
// escalates only at a guardrail (the bundle budget), with a decision card.
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { INPUT_LOCK_MS } from "../src/components/ApprovalCard";
import { WaitingView } from "../src/components/ExecutiveDesk";
import { buildAgents } from "../src/lib/agents";
import { escalationAnswerText } from "../src/lib/escalation";
import { buildGraph, filesByCall, outcomeText } from "../src/lib/graph";
import { waitingItems } from "../src/lib/waiting";
import { Main } from "../src/screens/Main";
import { useApprovals } from "../src/stores/approvals";
import { useEvents } from "../src/stores/events";
import { replayInto, team } from "./replay";

const CHAT = "chat_team";

async function graph() {
  await replayInto(team);
  const log = useEvents.getState().logs[CHAT];
  if (!log) throw new Error("no log");
  const agents = buildAgents(log, { pending: [], running: true });
  return buildGraph(agents, filesByCall(log.tools));
}

describe("return edges", () => {
  it("runs from a failed subagent back to the parent step that reacted, with the outcome", async () => {
    const g = await graph();
    const back = g.edges.filter((e) => e.kind === "return");
    expect(back.map((e) => [e.source, e.target, e.label, e.failed])).toEqual([
      [
        "agent:d_api",
        "step:m_rebuild",
        expect.stringMatching(/^done: added GET \/api\/usage/),
        false,
      ],
      ["agent:d_bundle", "step:m_fix", "failed: bundle 31 kB over budget", true],
    ]);
  });

  it("draws no return edge for a subagent that is still working", async () => {
    const g = await graph();
    const sources = g.edges.filter((e) => e.kind === "return").map((e) => e.source);
    expect(sources).not.toContain("agent:d_ui");
    expect(sources).not.toContain("agent:u_del");
  });

  it("shortens an outcome to its first sentence", () => {
    expect(outcomeText("Bundle 31 kB over budget. The rest.")).toBe("bundle 31 kB over budget");
    expect(outcomeText("GET route added")).toBe("GET route added");
    expect(outcomeText(null)).toBe("");
  });
});

describe("recoveries and escalations in the chat", () => {
  it("shows the subagent's own fix as a compact Recovered row", async () => {
    await replayInto(team);
    render(<Main />);
    const row = screen.getByRole("note", { name: "Recovered" });
    expect(row).toHaveTextContent("Fixed: usage days now split on UTC midnight, 6 of 6 tests pass");
  });

  it("puts the escalation on the Executive Desk, styled apart from approvals", async () => {
    await replayInto(team);
    const s = useApprovals.getState();
    const kinds = waitingItems(s.queues, s.requestedAt, s.egress, s.spendPause, s.escalations).map(
      (i) => i.kind,
    );
    expect(kinds.sort()).toEqual(["egress", "escalation"]);
    render(<WaitingView client={null} onOpenChat={() => {}} />);
    const card = screen.getByRole("alertdialog", { name: "Needs a decision" });
    expect(card.className).toContain("border-decide-line");
    expect(card).toHaveTextContent("Raise the bundle budget from 200 kB to 240 kB");
    expect(card).toHaveTextContent("Switched to a lighter chart import");
    expect(
      within(card).getByText(/cd '\/Users\/you\/Documents\/Texas Inference\/acme-site' &&/),
    ).toBeTruthy();
    expect(
      within(card)
        .getAllByRole("button")
        .map((b) => b.textContent),
    ).toEqual(["Approve recommendation", "Reply with another instruction", "Stop the task"]);
  });
});

describe("answering an escalation", () => {
  afterEach(() => vi.useRealTimers());

  it("sends the answer to the chat's main session as the user's next message", async () => {
    const client = await replayInto(team);
    vi.useFakeTimers();
    render(<Main client={client} />);
    const card = screen.getByRole("alertdialog", { name: "Needs a decision" });
    fireEvent.click(within(card).getByRole("button", { name: "Approve recommendation" }));
    expect(client.calls ?? []).toHaveLength(0); // the 700 ms input lock holds
    act(() => vi.advanceTimersByTime(INPUT_LOCK_MS));
    fireEvent.click(within(card).getByRole("button", { name: "Approve recommendation" }));
    await act(async () => {
      await Promise.resolve();
    });
    expect(client.calls).toContainEqual({
      command: "answer_escalation",
      args: [CHAT, "esc_bundle", "approve", undefined],
    });
    const items = useEvents.getState().logs[CHAT]?.items ?? [];
    const last = items.filter((i) => i.kind === "user").pop();
    const escalation = useApprovals.getState().escalationById["esc_bundle"];
    if (!escalation) throw new Error("no escalation");
    expect(last && "text" in last ? last.text : "").toBe(
      escalationAnswerText(escalation, "approve"),
    );
    expect(last && "text" in last ? last.text : "").toMatch(/^Answer to escalation esc_bundle/);
    expect(useApprovals.getState().escalations).toHaveLength(0);
    expect(screen.queryByRole("alertdialog", { name: "Needs a decision" })).toBeNull();
  });

  it("needs text before a reply goes out, and sends the reply text", async () => {
    const client = await replayInto(team);
    vi.useFakeTimers();
    render(<Main client={client} />);
    act(() => vi.advanceTimersByTime(INPUT_LOCK_MS));
    const card = screen.getByRole("alertdialog", { name: "Needs a decision" });
    fireEvent.click(within(card).getByRole("button", { name: "Reply with another instruction" }));
    fireEvent.click(within(card).getByRole("button", { name: /Send to the lead/ }));
    expect(client.calls ?? []).toHaveLength(0);
    fireEvent.change(within(card).getByLabelText("Your instruction"), {
      target: { value: "Raise the budget to 240 kB." },
    });
    fireEvent.click(within(card).getByRole("button", { name: /Send to the lead/ }));
    await act(async () => {
      await Promise.resolve();
    });
    const users = (useEvents.getState().logs[CHAT]?.items ?? []).filter((i) => i.kind === "user");
    const text = users.at(-1);
    expect(text && "text" in text ? text.text : "").toContain(
      "Do this instead: Raise the budget to 240 kB.",
    );
  });
});
