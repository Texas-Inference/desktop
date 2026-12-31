// Founder review: the Executive Desk (formerly Waiting for you), across every project, chat, and subagent.
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { INPUT_LOCK_MS } from "../src/components/ApprovalCard";
import { WaitingView } from "../src/components/ExecutiveDesk";
import { Main } from "../src/screens/Main";
import { stalledText, waitingItems } from "../src/lib/waiting";
import { useApprovals } from "../src/stores/approvals";
import { useChats } from "../src/stores/chats";
import { clock } from "../src/stores/clock";
import { replayInto, waiting } from "./replay";

function items() {
  const s = useApprovals.getState();
  return waitingItems(s.queues, s.requestedAt, s.egress, s.spendPause);
}

describe("waitingItems", () => {
  it("counts every approval (subagents included), egress request, and spend pause", async () => {
    await replayInto(waiting);
    const list = items();
    expect(list.map((i) => i.kind)).toEqual(["approval", "approval", "egress", "spend"]);
    const sessions = list.flatMap((i) => (i.kind === "approval" ? [i.approval.sessionId] : []));
    expect(sessions).toContain("sess_b_sub2");
    expect(list.map((i) => i.at)).toEqual([...list.map((i) => i.at)].sort((a, b) => a - b));
  });
});

describe("stalled check", () => {
  it("says nothing before 120 s and the minutes after", () => {
    expect(stalledText(1_000_000, 1_000_000 - 119_999)).toBeNull();
    expect(stalledText(1_000_000, 1_000_000 - 120_000)).toBe("No activity for 2 min");
    expect(stalledText(1_000_000, 1_000_000 - 301_000)).toBe("No activity for 5 min");
  });
});

describe("WaitingView", () => {
  afterEach(() => vi.useRealTimers());

  async function view() {
    const client = await replayInto(waiting);
    const answer = vi.spyOn(client, "answerApproval");
    vi.useFakeTimers();
    render(<WaitingView client={client} onOpenChat={() => {}} />);
    return { client, answer };
  }

  it("shows the count, project, chat, agent, wait time, and a card per approval", async () => {
    await view();
    // Round 3: the list is the Desk's "Needs you" section, with the same rules.
    expect(screen.getByRole("heading", { name: "Needs you" }).nextSibling).toHaveTextContent("4");
    const labels = screen.getAllByText(/Main agent|Subagent:/).map((n) => n.textContent);
    expect(labels).toEqual([
      "Main agent",
      "Subagent: Run the link checker on docs/api and report each failure.",
    ]);
    expect(screen.getAllByRole("alertdialog", { name: "Approval needed" })).toHaveLength(2);
    expect(screen.getByLabelText("Network access requested")).toHaveTextContent("docs.astro.build");
    expect(screen.getByLabelText("Spend pause")).toBeInTheDocument();
    expect(screen.getAllByText(/Waiting 2 min/).length).toBeGreaterThan(0);
  });

  it("keeps the 700 ms lock and no default focus on each card", async () => {
    const { answer } = await view();
    const cards = screen.getAllByRole("alertdialog", { name: "Approval needed" });
    for (const card of cards) {
      expect(card.contains(document.activeElement)).toBe(false);
      fireEvent.click(within(card).getByRole("button", { name: /Allow once/ }));
    }
    expect(answer).not.toHaveBeenCalled();
    act(() => vi.advanceTimersByTime(INPUT_LOCK_MS));
    fireEvent.click(within(cards[1] as HTMLElement).getByRole("button", { name: /Allow once/ }));
    expect(answer).toHaveBeenCalledWith("chat_links", "w_appr_b", "allow_once");
  });

  it("answers a number key only on the card that has focus", async () => {
    const { answer } = await view();
    act(() => vi.advanceTimersByTime(INPUT_LOCK_MS));
    fireEvent.keyDown(window, { key: "1" });
    expect(answer).not.toHaveBeenCalled();
    const second = screen.getAllByRole("alertdialog")[1] as HTMLElement;
    fireEvent.keyDown(within(second).getByRole("button", { name: /Deny/ }), { key: "3" });
    expect(answer).toHaveBeenCalledTimes(1);
    expect(answer).toHaveBeenCalledWith("chat_links", "w_appr_b", "deny");
  });

  it("drops answered items from the list", async () => {
    const { client } = await view();
    vi.useRealTimers();
    await act(() => client.answerApproval("chat_docs", "w_appr_a", "allow_once"));
    expect(screen.getAllByRole("alertdialog", { name: "Approval needed" })).toHaveLength(1);
    expect(items()).toHaveLength(3);
  });

  it("lists running chats with their step and flags the stalled one", async () => {
    await view();
    const running = screen.getByRole("region", { name: "Running" });
    const rows = within(running).getAllByRole("button");
    expect(rows).toHaveLength(3);
    const update = rows.find((r) => r.textContent?.includes("Q4 investor update"));
    expect(update).toHaveTextContent("Writing Updates/2026-Q4.md");
    expect(update).toHaveTextContent("No activity for 2 min");
    const docs = rows.find((r) => r.textContent?.includes("Rebuild the docs nav"));
    // Its last event is also over 2 min old, but it waits on the user, so it is not stalled.
    expect(docs).not.toHaveTextContent("No activity");
    expect(docs).toHaveTextContent("Waiting for you");
    expect(useChats.getState().lastEvent.chat_update).toBeLessThan(clock() - 120_000);
  });
});

describe("sidebar", () => {
  it("pins the Executive Desk above Projects with the total count", async () => {
    const client = await replayInto(waiting);
    render(<Main client={null} />);
    void client;
    const item = screen.getByRole("button", { name: /Executive Desk/ });
    expect(within(item).getByLabelText("4 need you")).toBeInTheDocument();
    const order = [
      ...document.querySelectorAll(
        "aside[data-region=sidebar] button, aside[data-region=sidebar] .label-caps",
      ),
    ].map((n) => n.textContent ?? "");
    expect(order.findIndex((t) => t.includes("Executive Desk"))).toBeLessThan(
      order.findIndex((t) => t === "Projects"),
    );
    fireEvent.click(item);
    expect(screen.getByRole("heading", { name: "Executive Desk" })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Needs you" })).toBeInTheDocument();
  });
});
