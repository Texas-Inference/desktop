// The whole fixture replayed through dispatch gives the expected UI state.
import { describe, expect, it } from "vitest";
import { applyEvent, applyUserPrompt } from "../src/core/dispatch";
import { fixtureClient } from "../src/core/fixtureClient";
import type { Timeline } from "../src/core/timeline";
import type { CoreEvent } from "../src/core/types.gen";
import shipRun from "../src/fixtures/ship-run.json";
import { settledKey, useApprovals } from "../src/stores/approvals";
import { useChats } from "../src/stores/chats";
import { OUTPUT_CAP, useEvents } from "../src/stores/events";
import { useProjects } from "../src/stores/projects";
import { useUi } from "../src/stores/ui";
import { toRows } from "../src/components/MessageList";

const timeline = shipRun as unknown as Timeline;
const CHAT = "chat_ship";

const KNOWN: Array<CoreEvent["type"]> = [
  "harness_status",
  "chat_updated",
  "turn_started",
  "turn_ended",
  "assistant_delta",
  "assistant_message",
  "thought_delta",
  "tool_call",
  "tool_update",
  "approval_requested",
  "approval_resolved",
  "tasks_updated",
  "usage",
  "files_changed",
  "egress_request",
  "spend_pause",
  "processes_changed",
  "error",
  "context_compacted",
];

async function replay(until?: string) {
  useChats.getState().setChats(timeline.chats);
  useChats.getState().select(CHAT);
  useProjects.getState().setProjects(timeline.projects);
  useProjects.getState().setTree("proj_acme", timeline.trees.proj_acme ?? []);
  const client = fixtureClient(timeline, { until: until ?? "end", speed: 0 });
  client.subscribe({ event: applyEvent, userPrompt: applyUserPrompt });
  // Let the replay loop's microtasks run.
  for (let i = 0; i < 50; i++) await Promise.resolve();
  return client;
}

describe("fixture", () => {
  it("uses only known CoreEvent types", () => {
    for (const step of timeline.steps) {
      if (step.event) expect(KNOWN).toContain(step.event.type);
    }
  });
});

describe("stores after the ship run", () => {
  it("builds the chat, nests the subagent, and collapses reads", async () => {
    await replay();
    const log = useEvents.getState().logs[CHAT];
    if (!log) throw new Error("no log");
    expect(log.items[0]).toMatchObject({ kind: "user" });
    expect(log.items.filter((i) => i.kind === "thought")).toHaveLength(1);
    const delegate = log.tools.c_delegate;
    expect(delegate?.children).toEqual(["s_read1", "s_read2", "s_edit"]);
    expect(log.items.some((i) => i.kind === "tool" && i.id === "s_read1")).toBe(false);
    const reads = toRows(log).filter((r) => r.kind === "reads");
    expect(reads[0]?.kind === "reads" && reads[0].tools.map((t) => t.call.id)).toEqual([
      "c_tree",
      "c_read1",
      "c_read2",
    ]);
    expect(log.tools.c_build?.output).toContain("[build] Complete!");
    expect(log.tools.c_build?.result?.exitCode).toBe(0);
    expect(log.items.at(-1)).toMatchObject({ kind: "turn_end", stopReason: "end_turn" });
    expect(useChats.getState().running[CHAT]).toBe(false);
    expect(useChats.getState().chats[CHAT]?.title).toBe("Ship card AB-31: pricing page");
  });

  it("records tasks, changes, the tree, and approvals", async () => {
    await replay();
    const log = useEvents.getState().logs[CHAT];
    expect(log?.tasks.filter((t) => t.state === "done")).toHaveLength(10);
    expect(log?.changes).toEqual([
      { path: "docs/plan/ab-31-pricing.md", kind: "added" },
      { path: "src/data/plans.json", kind: "added" },
      { path: "src/pages/pricing.md", kind: "added" },
      { path: "src/pages/index.md", kind: "modified" },
      { path: "package.json", kind: "modified" },
    ]);
    expect(useProjects.getState().trees.proj_acme).toContain("src/pages/pricing.md");
    expect(useApprovals.getState().queues[CHAT]).toEqual([]);
    expect(useApprovals.getState().settled[settledKey(CHAT, "c_share")]).toMatchObject({
      by: "user",
      decision: "allow_once",
    });
    expect(useApprovals.getState().settled[settledKey(CHAT, "c_write_plan")]).toMatchObject({
      by: "policy",
    });
    expect(useApprovals.getState().queues.chat_vault).toHaveLength(1);
  });

  it("auto-opens the right panel on Tasks, then Changes, once each", async () => {
    await replay();
    expect(useUi.getState().autoOpened[CHAT]).toEqual({ tasks: true, changes: true });
    expect(useUi.getState().tab).toBe("changes");
  });

  it("does not auto-open after the user closed the panel in that chat", async () => {
    useUi.getState().setTab("files");
    useUi.getState().closePanel(CHAT);
    await replay();
    expect(useUi.getState().panelOpen).toBe(false);
    expect(useUi.getState().tab).toBe("files");
  });

  it("pauses at a gate until the user answers", async () => {
    const client = await replay("approval-gate");
    expect(useApprovals.getState().queues[CHAT]?.map((a) => a.id)).toEqual([
      "appr_share",
      "appr_build",
    ]);
    expect(useChats.getState().running[CHAT]).toBe(true);
    void client;
  });

  it("drops the context bar and adds a muted line after a compact", async () => {
    await replay("compacted");
    expect(useChats.getState().usage[CHAT]).toEqual({ used: 18200, size: 128000 });
    const last = useEvents.getState().logs[CHAT]?.items.at(-1);
    expect(last).toMatchObject({ kind: "compacted", before: 112400, after: 18200 });
  });

  it("compactChat on the fixture client compacts the live usage", async () => {
    const client = await replay("end");
    await client.compactChat(CHAT);
    expect(useChats.getState().usage[CHAT]?.used).toBe(18000);
    expect(useEvents.getState().logs[CHAT]?.items.at(-1)).toMatchObject({
      kind: "compacted",
      before: 112400,
    });
  });

  it("caps live output at 1 MB per call", () => {
    useEvents.getState().addToolCall("c", {
      id: "t",
      tool: "shell",
      extension: "developer",
      category: "command",
      args: { command: "yes" },
      sessionId: "s",
    });
    const chunk = "y\n".repeat(300_000);
    for (let i = 0; i < 3; i++) {
      useEvents
        .getState()
        .updateTool("c", "t", { status: "in_progress", liveChunk: { text: chunk } });
    }
    const tool = useEvents.getState().logs.c?.tools.t;
    expect(tool?.output.length).toBe(OUTPUT_CAP);
    expect(tool?.outputTruncated).toBe(true);
  });

  it("reparents previously emitted child tool calls when subagentSessionId arrives", () => {
    const chatId = "c_reparent";
    const store = useEvents.getState();
    store.addToolCall(chatId, {
      id: "d1",
      tool: "delegate",
      extension: "summon",
      category: "subagent",
      args: { instructions: "first" },
      sessionId: "s_main",
    });
    store.addToolCall(chatId, {
      id: "d2",
      tool: "delegate",
      extension: "summon",
      category: "subagent",
      args: { instructions: "second" },
      sessionId: "s_main",
    });
    // Child calls arrive before either delegate announces subagentSessionId.
    store.addToolCall(chatId, {
      id: "child_a1",
      tool: "write",
      extension: "developer",
      category: "file",
      args: { path: "a.md" },
      sessionId: "sub_a",
    });
    store.addToolCall(chatId, {
      id: "child_b1",
      tool: "write",
      extension: "developer",
      category: "file",
      args: { path: "b.md" },
      sessionId: "sub_b",
    });
    store.addToolCall(chatId, {
      id: "child_a2",
      tool: "shell",
      extension: "developer",
      category: "command",
      args: { command: "ls" },
      sessionId: "sub_a",
    });

    // Before attribution, children sit at top-level items.
    expect(useEvents.getState().logs[chatId]?.items.map((i) => i.id)).toEqual([
      "d1",
      "d2",
      "child_a1",
      "child_b1",
      "child_a2",
    ]);

    // When d1 announces subagentSessionId in_progress, child_a1 and child_a2
    // reparent under d1 in chronological order and leave top-level items.
    store.updateTool(chatId, "d1", { status: "in_progress", subagentSessionId: "sub_a" });
    const afterD1 = useEvents.getState().logs[chatId];
    expect(afterD1?.tools.d1?.children).toEqual(["child_a1", "child_a2"]);
    expect(afterD1?.tools.child_a1?.call.parentId).toBe("d1");
    expect(afterD1?.tools.child_a2?.call.parentId).toBe("d1");
    expect(afterD1?.items.map((i) => i.id)).toEqual(["d1", "d2", "child_b1"]);

    // Subsequent calls from sub_a nest directly under d1, and completing d1
    // with the same subagentSessionId does not duplicate children.
    store.addToolCall(chatId, {
      id: "child_a3",
      tool: "edit",
      extension: "developer",
      category: "file",
      args: { path: "a.md" },
      sessionId: "sub_a",
    });
    store.updateTool(chatId, "d1", { status: "completed", subagentSessionId: "sub_a" });
    expect(useEvents.getState().logs[chatId]?.tools.d1?.children).toEqual([
      "child_a1",
      "child_a2",
      "child_a3",
    ]);
  });

  it("prevents cycles when a nested delegate linked via subagents names its ancestor session", () => {
    const chatId = "c_cycle";
    const store = useEvents.getState();
    store.addToolCall(chatId, {
      id: "d1",
      tool: "delegate",
      extension: "summon",
      category: "subagent",
      args: { instructions: "outer" },
      sessionId: "s_main",
    });
    store.updateTool(chatId, "d1", { status: "in_progress", subagentSessionId: "sub_1" });

    // Nested delegate d2 arrives WITHOUT parentId, so it resolves via log.subagents["sub_1"].
    store.addToolCall(chatId, {
      id: "d2",
      tool: "delegate",
      extension: "summon",
      category: "subagent",
      args: { instructions: "inner" },
      sessionId: "sub_1",
    });
    expect(useEvents.getState().logs[chatId]?.tools.d2?.call.parentId).toBe("d1");
    expect(useEvents.getState().logs[chatId]?.tools.d1?.children).toEqual(["d2"]);

    // Malformed update on d2 naming ancestor session "s_main" must NOT reparent d1 under d2.
    store.updateTool(chatId, "d2", { status: "in_progress", subagentSessionId: "s_main" });
    const log = useEvents.getState().logs[chatId];
    expect(log?.tools.d2?.children).toEqual([]);
    expect(log?.tools.d1?.children).toEqual(["d2"]);
    expect(log?.items.map((i) => i.id)).toEqual(["d1"]);
  });
});
