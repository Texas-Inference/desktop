// Founder review: the Agents tab, built from tool_call and tool_update only.
import { fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { AgentsPanel } from "../src/components/AgentsPanel";
import { buildAgents } from "../src/lib/agents";
import { useApprovals } from "../src/stores/approvals";
import { useEvents } from "../src/stores/events";
import { replayInto, waiting } from "./replay";

const CHAT = "chat_links";

async function links() {
  await replayInto(waiting);
  const log = useEvents.getState().logs[CHAT];
  if (!log) throw new Error("no log");
  const pending = useApprovals.getState().queues[CHAT] ?? [];
  return { log, pending };
}

describe("buildAgents", () => {
  it("lists the main agent, then each subagent nested by parent", async () => {
    const { log, pending } = await links();
    const agents = buildAgents(log, pending, true);
    expect(agents.map((a) => [a.id, a.depth])).toEqual([
      ["main", 0],
      ["b_del1", 1],
      ["s1_del2", 2],
    ]);
    expect(agents[1]?.name).toBe(
      "Check every external link in docs/ and list the dead ones with a replacement.",
    );
  });

  it("gives each agent its status, current tool, call count, and files", async () => {
    const { log, pending } = await links();
    const [main, sub, subSub] = buildAgents(log, pending, true);
    expect(main).toMatchObject({ status: "working", toolCount: 2, files: [] });
    expect(sub).toMatchObject({ status: "working", toolCount: 3, files: ["docs/guide.md"] });
    expect(subSub).toMatchObject({ status: "waiting", toolCount: 2 });
    expect(subSub?.current).toMatchObject({
      verb: "Running",
      target: "node scripts/check-links.mjs docs/api",
    });
    expect(sub?.startedAt).not.toBeNull();
  });

  it("marks finished and failed subagents", async () => {
    const { log } = await links();
    useEvents.getState().updateTool(CHAT, "s1_del2", { status: "failed" });
    useEvents.getState().updateTool(CHAT, "b_del1", { status: "completed" });
    const agents = buildAgents(useEvents.getState().logs[CHAT] ?? log, [], false);
    // Agents tab v2: the main agent is idle between turns, ready for the next prompt.
    expect(agents.map((a) => a.status)).toEqual(["idle", "done", "failed"]);
  });
});

describe("AgentsPanel", () => {
  it("renders one card per agent and scrolls the chat to a subagent's group", async () => {
    const { log, pending } = await links();
    const target = document.createElement("div");
    target.id = "agent-s1_del2";
    target.scrollIntoView = vi.fn();
    document.body.appendChild(target);
    render(<AgentsPanel log={log} pending={pending} running />);
    const list = screen.getByRole("list", { name: "Agents" });
    // One row button per agent. The selected row's step links are not cards.
    const cards = within(list)
      .getAllByRole("button")
      .filter((b) => b.hasAttribute("data-agent"));
    expect(cards).toHaveLength(3);
    expect(cards[2]).toHaveTextContent("Waiting for you");
    expect(cards[1]).toHaveTextContent("guide.md");
    fireEvent.click(cards[2] as HTMLElement);
    expect(target.scrollIntoView).toHaveBeenCalled();
    target.remove();
  });
});
