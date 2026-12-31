import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { ApprovalCard, INPUT_LOCK_MS } from "../src/components/ApprovalCard";
import { ChatHeader } from "../src/components/ChatHeader";
import { EscalationCard } from "../src/components/EscalationCard";
import { ExecutiveDesk } from "../src/components/ExecutiveDesk";
import { MessageList } from "../src/components/MessageList";
import { AUTO_COLLAPSE_THRESHOLD, ProjectList } from "../src/components/ProjectList";
import { RunningProcesses } from "../src/components/RunningProcesses";
import { SettingsModal } from "../src/components/SettingsModal";
import { DeskImprovements } from "../src/components/desk/DeskTabs";
import type { CoreClient, InitialState, McpServer, SkillInfo } from "../src/core/client";
import { applyEvent } from "../src/core/dispatch";
import { fixtureClient } from "../src/core/fixtureClient";
import type {
  Approval,
  ChatMeta,
  EgressGrantList,
  Escalation,
  ProjectMeta,
  Report,
  RuleDraft,
} from "../src/core/types.gen";
import { buildAgents } from "../src/lib/agents";
import { fuzzyFilter } from "../src/lib/fuzzy";
import { buildGraph, filesByCall, type StepNodeData } from "../src/lib/graph";
import { Root } from "../src/screens/Root";
import { knownApprovalCount, settledKey, useApprovals } from "../src/stores/approvals";
import { indexChatsByProject, useChats } from "../src/stores/chats";
import { EMPTY_LOG, useEvents } from "../src/stores/events";
import { marketingDraftKey, useMarketing } from "../src/stores/marketing";
import { useProcesses } from "../src/stores/processes";
import { useProjects } from "../src/stores/projects";
import { pruneAllChats, pruneAllProjects } from "../src/stores/prune";
import { useReports } from "../src/stores/reports";
import {
  RESTORE_DEBOUNCE_MS,
  RESTORE_KEY,
  flushRestore,
  loadSaved,
  restoreView,
  saveScroll,
  savedScrollKeys,
} from "../src/stores/restore";
import { useUi } from "../src/stores/ui";
import { shellApproval } from "./approvalFixtures";
import { installFlowMocks } from "./flowMocks";
import { team } from "./replay";

const invokeMock = vi.fn();
const listenMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invokeMock(...a) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: (...a: unknown[]) => listenMock(...a) }));

const { tauriClient } = await import("../src/core/tauriClient");

/** Deterministic PRNG (Mulberry32) so any simulation failure reproduces from its seed. */
function mulberry32(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function makeScaleData(projectCount: number, chatsPerProject: number) {
  const projects: ProjectMeta[] = [];
  const chats: ChatMeta[] = [];
  for (let p = 0; p < projectCount; p++) {
    const pid = `proj_${String(p).padStart(3, "0")}`;
    projects.push({
      id: pid,
      name: `Project ${String(p).padStart(3, "0")}`,
      root: `/workspace/${pid}`,
      missing: false,
      autoModeDefault: false,
    });
    for (let c = 0; c < chatsPerProject; c++) {
      const idx = p * chatsPerProject + c;
      const cid = `chat_${String(idx).padStart(4, "0")}`;
      const ts = `2026-12-${String(1 + (idx % 28)).padStart(2, "0")}T12:${String(idx % 60).padStart(2, "0")}:00Z`;
      chats.push({
        id: cid,
        projectId: pid,
        title: `Task ${idx} in ${pid}`,
        created: ts,
        updated: ts,
        running: false,
        pendingApprovals: 0,
        imported: false,
        autoMode: false,
      });
    }
  }
  return { projects, chats };
}

function deferred<T>() {
  let resolve!: (v: T) => void;
  let reject!: (err: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function makeReport(id: string, start: string, title: string, generated = start): Report {
  return {
    id,
    kind: "report",
    period: "day",
    title,
    start,
    end: start,
    generated,
    markdown: `# ${title}`,
    roles: [],
    lessons: [],
  };
}

describe("AB-303: Deterministic State-Machine Simulation (1,000 interleavings)", () => {
  it("preserves isolation, zero duplicates, and bounded memory across 1,000 seeded interleavings", () => {
    const SEED = 0xab303026;
    const rng = mulberry32(SEED);
    const pick = <T,>(arr: readonly T[]): T => arr[Math.floor(rng() * arr.length)] as T;

    const { projects: initialProjects, chats: initialChats } = makeScaleData(8, 3);
    let liveProjects = [...initialProjects];
    let liveChats = [...initialChats];

    useProjects.getState().setProjects(liveProjects);
    useChats.getState().setChats(liveChats);
    const offRestore = restoreView(liveChats.map((c) => c.id));
    useMarketing.getState().ensureInitialized(liveProjects);

    // Oracle model tracking ground-truth expectations.
    const expectedText = new Map<string, Map<string, string>>(); // chatId -> messageId -> text
    const pendingByChat = new Map<string, Map<string, Approval>>(); // chatId -> approvalId -> Approval
    const settledOracle = new Map<string, string>(); // `${chatId}:${toolCallId}` -> decision
    const editedMarketingHooks = new Map<string, string>(); // `${projectId}:${channel}` -> hook
    const approvedMarketingKeys = new Set<string>();
    const reportStarts = new Map<string, string>(); // reportId -> start
    const escalationsByChat = new Map<string, Set<string>>(); // chatId -> escalationIds
    const collidingToolIds = ["call_1", "call_2", "call_3"];
    let seq = 0;

    const assertInvariants = (step: number) => {
      const ctx = `seed=${SEED} step=${step}`;
      const liveChatIds = new Set(liveChats.map((c) => c.id));
      const liveProjectIds = new Set(liveProjects.map((p) => p.id));

      // 1. Bounded store sizes: zero orphaned chats/projects across every store after production pruning.
      const chatsState = useChats.getState();
      expect(Object.keys(chatsState.chats).length, ctx).toBe(liveChats.length);
      for (const cid of Object.keys(useEvents.getState().logs)) {
        expect(liveChatIds.has(cid), `${ctx} orphan log ${cid}`).toBe(true);
      }
      for (const cid of Object.keys(useProcesses.getState().byChat)) {
        expect(liveChatIds.has(cid), `${ctx} orphan process list ${cid}`).toBe(true);
      }
      for (const cid of savedScrollKeys()) {
        expect(liveChatIds.has(cid), `${ctx} orphan scroll ${cid}`).toBe(true);
      }
      for (const pid of Object.keys(useUi.getState().modes)) {
        expect(liveProjectIds.has(pid), `${ctx} orphan mode ${pid}`).toBe(true);
      }
      const apprState = useApprovals.getState();
      for (const escId of Object.keys(apprState.escalationById)) {
        const owner = apprState.escalationChatById[escId];
        expect(owner && liveChatIds.has(owner), `${ctx} orphan escalationById ${escId}`).toBe(true);
      }
      for (const escId of Object.keys(apprState.escalationAnswers)) {
        const owner = apprState.escalationChatById[escId];
        expect(owner && liveChatIds.has(owner), `${ctx} orphan escalationAnswer ${escId}`).toBe(
          true,
        );
      }

      // 2. Pending approvals & `known` map stay strictly bounded (no memory leak).
      let totalPending = 0;
      for (const m of pendingByChat.values()) totalPending += m.size;
      expect(knownApprovalCount(), `${ctx} known map leaked`).toBe(totalPending);
      expect(Object.keys(apprState.requestedAt).length, `${ctx} requestedAt leaked`).toBe(
        totalPending,
      );

      // 3. Settled decisions never collide across chats sharing `call_1`/`call_2`/`call_3`.
      const settled = apprState.settled;
      for (const [k, decision] of settledOracle) {
        expect(settled[k]?.decision, `${ctx} settled mismatch ${k}`).toBe(decision);
      }

      // 4. Zero duplicate message IDs in any chat log, exact streaming concatenation.
      const logs = useEvents.getState().logs;
      for (const [cid, msgs] of expectedText) {
        if (!liveChatIds.has(cid)) continue;
        const log = logs[cid];
        expect(log, `${ctx} missing log ${cid}`).toBeDefined();
        if (!log) continue;
        const seenIds = new Set<string>();
        for (const item of log.items) {
          if (item.kind === "assistant" || item.kind === "thought") {
            const key = `${item.kind}:${item.id}`;
            expect(seenIds.has(key), `${ctx} duplicate item ${key} in ${cid}`).toBe(false);
            seenIds.add(key);
          }
        }
        for (const [mid, text] of msgs) {
          const found = log.items.find((i) => i.kind === "assistant" && i.id === mid);
          expect(found?.kind === "assistant" ? found.text : "", `${ctx} text ${cid}/${mid}`).toBe(
            text,
          );
        }
      }

      // 5. Reports always stay sorted by `start` descending and top report matches max oracle start.
      const reports = useReports.getState().reports;
      expect(reports.length, `${ctx} report count`).toBe(reportStarts.size);
      if (reportStarts.size > 0) {
        const maxStart = [...reportStarts.values()].sort().at(-1);
        expect(reports[0]?.start, `${ctx} latest report mismatch`).toBe(maxStart);
      }
      for (let i = 1; i < reports.length; i++) {
        expect(
          (reports[i - 1] as Report).start >= (reports[i] as Report).start,
          `${ctx} reports out of order`,
        ).toBe(true);
      }

      // 6. Marketing edited & approved drafts preserved across toggles/adds.
      const mState = useMarketing.getState();
      for (const [k, hook] of editedMarketingHooks) {
        const preserved = mState.preserved[k];
        expect(preserved?.hook, `${ctx} marketing hook lost for ${k}`).toBe(hook);
      }
      for (const k of approvedMarketingKeys) {
        expect(mState.preserved[k]?.status, `${ctx} marketing approval lost for ${k}`).toBe(
          "approved",
        );
      }
    };

    for (let step = 0; step < 1000; step++) {
      const op = Math.floor(rng() * 9);

      if (op === 0 && liveChats.length > 0) {
        // Select a chat and record scroll position.
        const target = pick(liveChats);
        useChats.getState().select(target.id);
        useUi.getState().setView("chat");
        saveScroll(target.id, Math.floor(rng() * 1000));
      } else if (op === 1 && liveChats.length > 0) {
        // Stream tokens into a random chat.
        const target = pick(liveChats);
        const msgBucket = expectedText.get(target.id) ?? new Map<string, string>();
        expectedText.set(target.id, msgBucket);
        const existingIds = [...msgBucket.keys()];
        const mid =
          existingIds.length > 0 && rng() < 0.75
            ? (existingIds[existingIds.length - 1] as string)
            : `msg_${++seq}`;
        const chunk = `tok${seq} `;
        applyEvent({ type: "assistant_delta", chatId: target.id, messageId: mid, text: chunk });
        msgBucket.set(mid, (msgBucket.get(mid) ?? "") + chunk);
      } else if (op === 2 && liveChats.length > 0) {
        // Request approval with colliding toolCallId across chats.
        const target = pick(liveChats);
        const toolCallId = pick(collidingToolIds);
        const approvalId = `appr_${++seq}`;
        const approval = shellApproval(`echo ${seq}`, { id: approvalId, toolCallId });
        applyEvent({ type: "approval_requested", chatId: target.id, approval });
        const chatPending = pendingByChat.get(target.id) ?? new Map<string, Approval>();
        chatPending.set(approvalId, approval);
        pendingByChat.set(target.id, chatPending);
      } else if (op === 3) {
        // Resolve a random pending approval.
        const nonEmpty = [...pendingByChat.entries()].filter(([, m]) => m.size > 0);
        if (nonEmpty.length > 0) {
          const [cid, m] = pick(nonEmpty);
          const [aid, approval] = pick([...m.entries()]);
          const decision = rng() < 0.5 ? "allow_once" : "deny";
          applyEvent({
            type: "approval_resolved",
            chatId: cid,
            approvalId: aid,
            decision,
            by: "user",
          });
          m.delete(aid);
          settledOracle.set(settledKey(cid, approval.toolCallId), decision);
        }
      } else if (op === 4) {
        // Marketing coordinator: toggle folder, revise draft, approve draft, or synthesize.
        const m = useMarketing.getState();
        const sub = Math.floor(rng() * 4);
        if (sub === 0 && m.projects.length > 0) {
          const p = pick(m.projects);
          m.toggleProject(p.id);
        } else if (sub === 1 && m.drafts.length > 0) {
          const d = pick(m.drafts);
          const hook = `Verified ship update ${++seq} for ${d.projectId}.`;
          m.revise(d.id, { hook, body: "Concrete local benchmarks and zero regressions." });
          const k = marketingDraftKey(d.projectId, d.channel);
          editedMarketingHooks.set(k, hook);
          approvedMarketingKeys.delete(k);
        } else if (sub === 2 && m.drafts.length > 0) {
          const eligible = m.drafts.filter(
            (d) => d.qualityReport.passed && d.status !== "approved",
          );
          if (eligible.length > 0) {
            const d = pick(eligible);
            m.approve(d.id);
            approvedMarketingKeys.add(marketingDraftKey(d.projectId, d.channel));
          }
        } else {
          m.synthesize();
        }
      } else if (op === 5) {
        // Out-of-order report arrival.
        const day = 1 + Math.floor(rng() * 25);
        const start = `2026-12-${String(day).padStart(2, "0")}T00:00:00Z`;
        const rid = `rep_day_${day}`;
        reportStarts.set(rid, start);
        applyEvent({ type: "report_ready", report: makeReport(rid, start, `Day ${day}`) });
      } else if (op === 6 && liveChats.length > 4 && rng() < 0.2) {
        // Delete a chat (and empty project) via production pruneAllChats/pruneAllProjects helpers.
        const victim = pick(liveChats);
        liveChats = liveChats.filter((c) => c.id !== victim.id);
        const keepChats = new Set(liveChats.map((c) => c.id));

        expectedText.delete(victim.id);
        pendingByChat.delete(victim.id);
        escalationsByChat.delete(victim.id);
        for (const k of [...settledOracle.keys()]) {
          if (k.startsWith(`${victim.id}:`)) settledOracle.delete(k);
        }

        pruneAllChats(keepChats);

        if (liveProjects.length > 3 && !liveChats.some((c) => c.projectId === victim.projectId)) {
          liveProjects = liveProjects.filter((p) => p.id !== victim.projectId);
          pruneAllProjects(liveProjects.map((p) => p.id));
          for (const k of [...editedMarketingHooks.keys()]) {
            if (k.startsWith(`${victim.projectId}:`)) editedMarketingHooks.delete(k);
          }
          for (const k of [...approvedMarketingKeys]) {
            if (k.startsWith(`${victim.projectId}:`)) approvedMarketingKeys.delete(k);
          }
        }
      } else if (op === 7 && liveChats.length > 0) {
        // Processes changed in a random chat.
        const target = pick(liveChats);
        const count = Math.floor(rng() * 3);
        const procs = Array.from({ length: count }, (_, i) => ({
          pid: 1000 + ++seq + i,
          toolCallId: `proc_t_${seq}`,
          command: `pnpm watch ${seq}`,
          started: "2026-12-13T00:00:00Z",
        }));
        applyEvent({ type: "processes_changed", chatId: target.id, processes: procs });
      } else if (op === 8 && liveChats.length > 0) {
        // Escalation requested or resolved.
        const target = pick(liveChats);
        const existing = escalationsByChat.get(target.id);
        if (existing && existing.size > 0 && rng() < 0.5) {
          const eid = [...existing][0] as string;
          applyEvent({
            type: "escalation_resolved",
            chatId: target.id,
            escalationId: eid,
            answer: "approve",
          });
        } else {
          const eid = `esc_${++seq}`;
          applyEvent({
            type: "escalation_requested",
            chatId: target.id,
            escalation: {
              id: eid,
              toolCallId: `t_esc_${seq}`,
              title: `Decision ${seq}`,
              failed: "Guardrail",
              evidence: { lines: [] },
              tried: [],
              recommendation: "Proceed",
              agent: { sessionId: "s1", role: "Lead" },
              options: [{ id: "ok", kind: "approve", label: "Approve" }],
            },
          });
          const set = escalationsByChat.get(target.id) ?? new Set<string>();
          set.add(eid);
          escalationsByChat.set(target.id, set);
        }
      }

      if (step % 25 === 0) assertInvariants(step);
    }

    assertInvariants(1000);
    offRestore();
  });
});

describe("AB-303: 100-Project / 500-Chat Scale & Startup Storm Prevention", () => {
  beforeAll(installFlowMocks);
  beforeEach(() => {
    invokeMock.mockReset();
    listenMock.mockReset();
  });

  it("fetches initialState once from Root->Main and lazy-loads listTree and loadChat", async () => {
    const { projects, chats } = makeScaleData(100, 5);
    const activeChat = chats[0] as ChatMeta;
    const base = fixtureClient(team, { speed: 0 });
    const initialStateSpy = vi.fn<() => Promise<InitialState>>().mockResolvedValue({
      projects,
      chats,
      activeChatId: activeChat.id,
    });
    const listTreeSpy = vi
      .fn<(pid: string) => Promise<string[]>>()
      .mockResolvedValue(["README.md"]);
    const loadChatSpy = vi.fn<(cid: string) => Promise<number>>().mockResolvedValue(0);
    const client: CoreClient = {
      ...base,
      appStatus: vi.fn().mockResolvedValue({
        apiKeySet: true,
        defaultProjectLocation: "/workspace",
        windowsCommands: false,
      }),
      initialState: initialStateSpy,
      listTree: listTreeSpy,
      loadChat: loadChatSpy,
      listReports: vi.fn().mockResolvedValue([]),
      subscribe: vi.fn(() => () => {}),
    };

    render(<Root client={client} />);

    await waitFor(() => expect(screen.getByLabelText("Projects")).toBeInTheDocument());
    expect(initialStateSpy).toHaveBeenCalledTimes(1);
    expect(listTreeSpy).toHaveBeenCalledTimes(1);
    expect(listTreeSpy).toHaveBeenCalledWith("proj_000");
    expect(loadChatSpy).toHaveBeenCalledTimes(1);
    expect(loadChatSpy).toHaveBeenCalledWith(activeChat.id);

    // Expanding another collapsed project lazily loads only its tree.
    fireEvent.click(screen.getByRole("button", { name: "Project 005" }));
    await waitFor(() => expect(listTreeSpy).toHaveBeenCalledWith("proj_005"));
    expect(listTreeSpy).toHaveBeenCalledTimes(2);

    // Clicking a chat in Project 005 clears stale focusedApproval/selectedAgent and lazily loads that chat.
    useUi.getState().focusApproval("appr_old");
    useUi.getState().selectAgent("sub_old");
    fireEvent.click(screen.getByRole("button", { name: /Task 25 in proj_005/ }));
    await waitFor(() => expect(loadChatSpy).toHaveBeenCalledWith("chat_0025"));
    expect(useUi.getState().focusedApproval).toBeNull();
    expect(useUi.getState().selectedAgent).toBeNull();
  });

  it("renders 100 projects / 500 chats with O(C) pre-index, collapsed inactive projects, and quick search", () => {
    const { projects, chats } = makeScaleData(100, 5);
    const firstChat = chats[0] as ChatMeta;
    useProjects.getState().setProjects(projects);
    useChats.getState().setChats(chats);
    useChats.getState().select(firstChat.id);

    const t0 = performance.now();
    const indexed = indexChatsByProject(useChats.getState().chats);
    expect(indexed.size).toBe(100);
    expect(indexed.get("proj_042")).toHaveLength(5);

    const onSelect = vi.fn();
    render(<ProjectList onSelectChat={onSelect} />);
    const elapsed = performance.now() - t0;
    expect(elapsed).toBeLessThan(1000);

    // Inactive projects start collapsed when projects.length > AUTO_COLLAPSE_THRESHOLD.
    expect(projects.length).toBeGreaterThan(AUTO_COLLAPSE_THRESHOLD);
    expect(screen.getByRole("button", { name: "Project 000" })).toHaveAttribute(
      "aria-expanded",
      "true",
    );
    expect(screen.getByRole("button", { name: "Project 087" })).toHaveAttribute(
      "aria-expanded",
      "false",
    );
    expect(screen.queryByText("Task 435 in proj_087")).toBeNull();

    // Quick search filter finds project #87 and expands its chats.
    fireEvent.change(screen.getByRole("searchbox", { name: "Filter projects" }), {
      target: { value: "087" },
    });
    expect(screen.getByText("Task 435 in proj_087")).toBeInTheDocument();
    expect(screen.queryByText("Project 000")).toBeNull();
  });

  it("prevents StrictMode double-replay in tauriClient.subscribe and loads chats lazily", async () => {
    const firstListen = deferred<() => void>();
    const secondListen = deferred<() => void>();
    const unlisten1 = vi.fn();
    const unlisten2 = vi.fn();
    listenMock.mockReturnValueOnce(firstListen.promise).mockReturnValueOnce(secondListen.promise);

    const load1 = deferred<{
      entries: Array<{ kind: "user"; text: string }>;
      unreadable: number;
    }>();
    invokeMock.mockImplementation((cmd: string, args: { chatId?: string }) => {
      if (cmd === "list_projects") return Promise.resolve([team.projects[0]]);
      if (cmd === "list_chats") return Promise.resolve(team.chats);
      if (cmd === "load_chat" && args.chatId === "chat_team") return load1.promise;
      return Promise.resolve(null);
    });

    const client = tauriClient();
    await client.initialState();

    const received: string[] = [];
    const handlers = {
      event: () => {},
      userPrompt: (cid: string, text: string) => received.push(`${cid}:${text}`),
    };

    // Simulate React StrictMode: mount 1 -> subscribe -> loadChat -> unmount 1 -> mount 2 -> subscribe -> loadChat.
    const off1 = client.subscribe(handlers);
    void client.loadChat?.("chat_team");
    firstListen.resolve(unlisten1);
    await Promise.resolve();
    await Promise.resolve();

    // Unmount 1 while load_chat is still awaiting.
    off1();
    expect(unlisten1).toHaveBeenCalledTimes(1);

    // Mount 2 subscribes and requests the same chat.
    const off2 = client.subscribe(handlers);
    void client.loadChat?.("chat_team");
    secondListen.resolve(unlisten2);
    await Promise.resolve();
    await Promise.resolve();

    // Now load_chat resolves: mount 1 must drop it, mount 2 replays it ONCE.
    load1.resolve({ entries: [{ kind: "user", text: "Hello once" }], unreadable: 0 });
    await waitFor(() => expect(received).toEqual(["chat_team:Hello once"]));

    // Never eagerly loaded the other chats in team.chats.
    const loadCalls = invokeMock.mock.calls.filter((c) => c[0] === "load_chat");
    expect(loadCalls.every((c) => (c[1] as { chatId: string }).chatId === "chat_team")).toBe(true);
    off2();
  });

  it("handles O(1) tail streaming append, Map-indexed buildGraph, and 20k-path fuzzyFilter fast", () => {
    // 1. O(1) streaming append on a chat with 400 existing items.
    const ev = useEvents.getState();
    for (let i = 0; i < 400; i++) {
      ev.addUser("c_stream", `u_${i}`, `prompt ${i}`);
    }
    const tStream = performance.now();
    for (let i = 0; i < 4000; i++) {
      ev.appendText("c_stream", "assistant", "m_tail", "a");
    }
    const streamMs = performance.now() - tStream;
    expect(streamMs).toBeLessThan(1000);
    const tail = useEvents.getState().logs.c_stream?.items.at(-1);
    expect(tail?.kind === "assistant" && tail.text.length).toBe(4000);

    // 2. Map-indexed order in buildGraph across 250 steps.
    for (let i = 0; i < 250; i++) {
      ev.addToolCall("c_graph", {
        id: `cmd_${i}`,
        tool: "shell",
        extension: "developer",
        category: "command",
        args: { command: `echo ${i}` },
        sessionId: "main",
      });
      ev.updateTool("c_graph", `cmd_${i}`, {
        status: "completed",
        result: { text: "ok", exitCode: 0, truncated: false },
      });
    }
    const log = useEvents.getState().logs.c_graph;
    expect(log).toBeDefined();
    if (!log) throw new Error("missing c_graph log");
    const tGraph = performance.now();
    const agents = buildAgents(log, { chatId: "c_graph", pending: [], running: false });
    const graph = buildGraph(agents, filesByCall(log.tools));
    const graphMs = performance.now() - tGraph;
    expect(graphMs).toBeLessThan(500);
    const orders = graph.nodes
      .filter((n) => n.data.kind === "step")
      .map((n) => (n.data as StepNodeData).order);
    expect(orders).toHaveLength(250);
    expect(orders[0]).toBe(1);
    expect(orders[249]).toBe(250);

    // 3. 20,000-path fuzzyFilter benchmark.
    const paths: string[] = [];
    for (let i = 0; i < 19_999; i++) {
      paths.push(`packages/pkg-${i % 50}/src/modules/mod-${i % 200}/file-${i}.ts`);
    }
    paths.push("packages/core/src/billing-engine.ts");

    const tFuzzy = performance.now();
    expect(fuzzyFilter(paths, "")).toHaveLength(8);
    expect(fuzzyFilter(paths, "s")).toHaveLength(8);
    const hit = fuzzyFilter(paths, "billing-engine.ts");
    const fuzzyMs = performance.now() - tFuzzy;
    expect(hit[0]).toBe("packages/core/src/billing-engine.ts");
    expect(fuzzyMs).toBeLessThan(500);
  });

  it("debounces restore.ts localStorage writes, ignores non-persisted UI fields, and prunes deleted IDs", () => {
    vi.useFakeTimers();
    try {
      localStorage.setItem(
        RESTORE_KEY,
        JSON.stringify({
          chatId: "chat_1",
          view: "chat",
          panelOpen: true,
          tab: "files",
          deskTab: "home",
          chatPane: "messages",
          scroll: { chat_1: 120, chat_deleted: 999 },
        }),
      );
      const setItemSpy = vi.spyOn(Storage.prototype, "setItem");
      const off = restoreView(["chat_1"]);
      flushRestore();
      setItemSpy.mockClear();

      // Deleted chat scroll entry was pruned on restore.
      expect(savedScrollKeys()).toEqual(["chat_1"]);

      // Non-persisted UI fields must NOT schedule localStorage writes.
      useUi.getState().selectPath("src/index.ts");
      useUi.getState().selectAgent("sub_1");
      useUi.getState().focusApproval("appr_1");
      useUi.getState().setShowDiff(true);
      useUi.getState().setDockTab("agents");
      vi.advanceTimersByTime(RESTORE_DEBOUNCE_MS * 3);
      expect(setItemSpy).not.toHaveBeenCalled();

      // Rapid scroll + tab bursts coalesce into a single debounced write.
      for (let i = 0; i < 20; i++) saveScroll("chat_1", i * 10);
      useUi.getState().setTab("changes");
      expect(setItemSpy).not.toHaveBeenCalled();

      vi.advanceTimersByTime(RESTORE_DEBOUNCE_MS);
      expect(setItemSpy).toHaveBeenCalledTimes(1);
      expect(loadSaved()).toMatchObject({ tab: "changes", scroll: { chat_1: 190 } });
      off();
      setItemSpy.mockRestore();
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("AB-303: Team Views, Button Safety, and View Transitions", () => {
  it("guards DeskImprovements against out-of-order draftRule responses and lessonId mismatch", async () => {
    const weekReport: Report = {
      id: "rep_week",
      kind: "report",
      period: "week",
      title: "Week of Dec 7",
      start: "2026-12-07T00:00:00Z",
      end: "2026-12-13T00:00:00Z",
      generated: "2026-12-13T00:00:00Z",
      markdown: "# Weekly",
      roles: [],
      lessons: [
        {
          id: "l_a",
          title: "Lesson A",
          detail: "Detail A",
          occurrences: 3,
          target: "hints.md",
          ruleDraft: "Rule A",
        },
        {
          id: "l_b",
          title: "Lesson B",
          detail: "Detail B",
          occurrences: 4,
          target: "hints.md",
          ruleDraft: "Rule B",
        },
      ],
    };
    useReports.getState().setReports([weekReport]);

    const dA = deferred<RuleDraft>();
    const dB = deferred<RuleDraft>();
    const applyRule = vi.fn().mockResolvedValue({});
    const client: CoreClient = {
      ...fixtureClient(team, { speed: 0 }),
      draftRule: vi.fn((id: string) => (id === "l_a" ? dA.promise : dB.promise)),
      applyRule,
    };

    render(<DeskImprovements client={client} />);
    const itemA = document.querySelector('[data-lesson="l_a"]') as HTMLElement;
    const itemB = document.querySelector('[data-lesson="l_b"]') as HTMLElement;

    // Click Lesson A (slow), then Lesson B (fast).
    fireEvent.click(within(itemA).getByRole("button", { name: "Make this a rule" }));
    fireEvent.click(within(itemB).getByRole("button", { name: "Make this a rule" }));

    // Resolve B first, then stale A afterwards.
    dB.resolve({ lessonId: "l_b", file: "hints-b.md", old: "oldB", new: "newB", removed: [] });
    await waitFor(() => expect(within(itemB).getByText(/hints-b\.md/)).toBeInTheDocument());

    dA.resolve({ lessonId: "l_a", file: "hints-a.md", old: "oldA", new: "newA", removed: [] });
    await act(async () => {
      await Promise.resolve();
    });

    // Stale A response must NOT overwrite B's draft!
    expect(within(itemB).getByText(/hints-b\.md/)).toBeInTheDocument();
    expect(within(itemB).queryByText(/hints-a\.md/)).toBeNull();

    const approveBtn = within(itemB).getByRole("button", { name: "Approve change" });
    expect(approveBtn).toBeEnabled();
    fireEvent.click(approveBtn);
    await waitFor(() => expect(applyRule).toHaveBeenCalledWith("l_b"));
  });

  it("sorts useReports by start descending so yesterday's report never hijacks Today", () => {
    useReports
      .getState()
      .upsert(makeReport("rep_today", "2026-12-13T00:00:00Z", "All projects, Dec 13"));
    useReports
      .getState()
      .upsert(makeReport("rep_yesterday", "2026-12-12T00:00:00Z", "All projects, Dec 12"));

    useUi.getState().setDeskTab("today");
    render(<ExecutiveDesk client={null} onOpenChat={() => {}} />);
    expect(screen.getByRole("article", { name: "All projects, Dec 13" })).toBeInTheDocument();
  });

  it("preserves MarketingCoordinator edits and approvals across toggles, adds, and closing Settings", () => {
    useProjects.getState().setProjects(team.projects);
    const client = fixtureClient(team, { speed: 0 });
    const { unmount } = render(
      <SettingsModal client={client} initial="marketing" onClose={() => {}} />,
    );

    const p0 = team.projects[0] as ProjectMeta;
    const p1 = team.projects[1] as ProjectMeta;
    const projectName = p0.name;
    const card = screen.getByRole("article", { name: `${projectName} X draft` });
    fireEvent.click(within(card).getByRole("button", { name: "Edit" }));
    fireEvent.change(within(card).getByLabelText("Draft hook"), {
      target: { value: `${projectName} shipped deterministic scale fixes.` },
    });
    fireEvent.click(within(card).getByRole("button", { name: "Save revision" }));
    fireEvent.click(within(card).getByRole("button", { name: "Approve" }));
    expect(within(card).getByText("Approved")).toBeInTheDocument();

    // Toggle another folder and add a new folder.
    fireEvent.click(screen.getByRole("switch", { name: `Toggle ${p1.name}` }));
    fireEvent.click(screen.getByRole("button", { name: /Add project folder/ }));
    const form = screen.getByRole("region", { name: "Add project folder form" });
    fireEvent.change(within(form).getByLabelText("Project name"), { target: { value: "Bench" } });
    fireEvent.change(within(form).getByLabelText("Project path"), {
      target: { value: "~/Desktop/bench" },
    });
    fireEvent.click(within(form).getByRole("button", { name: "Connect folder" }));

    // Close Settings (unmount) and reopen Settings (remount).
    unmount();
    render(<SettingsModal client={client} initial="marketing" onClose={() => {}} />);

    const reopened = screen.getByRole("article", { name: `${projectName} X draft` });
    expect(reopened).toHaveTextContent(`${projectName} shipped deterministic scale fixes.`);
    expect(within(reopened).getByText("Approved")).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "Toggle Bench" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
  });

  it("handles errors and in-flight locks across RunningProcesses, ChatHeader, ApprovalCard, EscalationCard, DeskPeriod, and SettingsModal", async () => {
    // 1. RunningProcesses: rejected stop re-enables button and shows error alert.
    useProcesses
      .getState()
      .set("c1", [
        { pid: 9001, toolCallId: "t1", command: "npm run dev", started: new Date().toISOString() },
      ]);
    const stopDeferred = deferred<undefined>();
    render(<RunningProcesses chatId="c1" onStop={() => stopDeferred.promise} />);
    fireEvent.click(screen.getByRole("button", { name: "1 running process" }));
    const stopBtn = screen.getByRole("button", { name: "Stop" });
    fireEvent.click(stopBtn);
    expect(screen.getByRole("button", { name: "Stopping" })).toBeDisabled();
    stopDeferred.reject(new Error("permission denied"));
    expect(await screen.findByRole("alert")).toHaveTextContent("permission denied");
    expect(screen.getByRole("button", { name: "Stop" })).toBeEnabled();

    // 2. ChatHeader Compact: in-flight disable + error alert.
    const compactDeferred = deferred<undefined>();
    const chat: ChatMeta = {
      id: "c1",
      projectId: "p1",
      title: "Demo",
      created: "2026-12-13T00:00:00Z",
      updated: "2026-12-13T00:00:00Z",
      running: false,
      pendingApprovals: 0,
      imported: false,
      autoMode: false,
    };
    render(
      <ChatHeader
        chat={chat}
        projectName="P1"
        usage={{ used: 10_000, size: 100_000 }}
        running={false}
        panelOpen={false}
        onRename={() => {}}
        onCompact={() => compactDeferred.promise}
        onTogglePanel={() => {}}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Compact" }));
    expect(screen.getByRole("button", { name: "Compacting" })).toBeDisabled();
    compactDeferred.reject(new Error("compact failed"));
    expect(await screen.findByText("compact failed")).toBeInTheDocument();

    // 3. ApprovalCard & EscalationCard: in-flight disable + error alert.
    vi.useFakeTimers();
    const apprDeferred = deferred<undefined>();
    const onApproval = vi.fn(() => apprDeferred.promise);
    const apprView = render(
      <ApprovalCard
        approval={shellApproval("pnpm test")}
        position={1}
        queueLength={1}
        onAnswer={onApproval}
      />,
    );
    act(() => vi.advanceTimersByTime(INPUT_LOCK_MS));
    const allowBtn = within(apprView.container).getByRole("button", { name: /Allow once/ });
    fireEvent.click(allowBtn);
    fireEvent.click(allowBtn); // Double-click ignored while in flight.
    expect(onApproval).toHaveBeenCalledTimes(1);
    expect(allowBtn).toBeDisabled();
    vi.useRealTimers();
    apprDeferred.reject(new Error("approval rpc error"));
    expect(await within(apprView.container).findByRole("alert")).toHaveTextContent(
      "approval rpc error",
    );

    vi.useFakeTimers();
    const escDeferred = deferred<undefined>();
    const esc: Escalation = {
      id: "esc_1",
      toolCallId: "t_esc",
      title: "Budget exceeded",
      failed: "Build too large",
      evidence: { command: "pnpm build", exitCode: 1, lines: ["overflow"] },
      tried: ["Tree-shook imports"],
      recommendation: "Raise budget",
      agent: { sessionId: "s1", role: "Lead" },
      options: [
        { id: "opt_approve", kind: "approve", label: "Approve" },
        { id: "opt_stop", kind: "stop", label: "Stop" },
      ],
    };
    const onEsc = vi.fn(() => escDeferred.promise);
    const escView = render(<EscalationCard escalation={esc} onAnswer={onEsc} />);
    act(() => vi.advanceTimersByTime(INPUT_LOCK_MS));
    const escApprove = within(escView.container).getByRole("button", { name: "Approve" });
    fireEvent.click(escApprove);
    fireEvent.click(escApprove);
    expect(onEsc).toHaveBeenCalledTimes(1);
    expect(escApprove).toBeDisabled();
    vi.useRealTimers();
    escDeferred.reject(new Error("escalation rpc error"));
    expect(await within(escView.container).findByRole("alert")).toHaveTextContent(
      "escalation rpc error",
    );

    // 4. DeskPeriod Regenerate: in-flight disable + error alert.
    useReports.getState().setReports([makeReport("r1", "2026-12-13T00:00:00Z", "All, Dec 13")]);
    useUi.getState().setDeskTab("today");
    const regenDeferred = deferred<undefined>();
    const deskClient: CoreClient = {
      ...fixtureClient(team, { speed: 0 }),
      generateReport: vi.fn(() => regenDeferred.promise),
    };
    const deskView = render(<ExecutiveDesk client={deskClient} onOpenChat={() => {}} />);
    fireEvent.click(within(deskView.container).getByRole("button", { name: "Regenerate" }));
    expect(within(deskView.container).getByRole("button", { name: "Regenerating" })).toBeDisabled();
    regenDeferred.reject(new Error("report build failed"));
    expect(await within(deskView.container).findByRole("alert")).toHaveTextContent(
      "report build failed",
    );

    // 5. SettingsModal: deleted picked project falls back cleanly to projects[0].id & catches errors.
    const proj0 = team.projects[0] as ProjectMeta;
    const proj1 = team.projects[1] as ProjectMeta;
    useProjects.getState().setProjects(team.projects);
    const settingsClient: CoreClient = {
      ...fixtureClient(team, { speed: 0 }),
      revokeEgressGrant: vi.fn().mockRejectedValue(new Error("revoke failed")),
    };
    const settingsView = render(
      <SettingsModal client={settingsClient} initial="network" onClose={() => {}} />,
    );
    const picker = within(settingsView.container).getByLabelText("Project") as HTMLSelectElement;
    fireEvent.change(picker, { target: { value: proj1.id } });
    expect(picker.value).toBe(proj1.id);

    // Delete the picked project from store -> SettingsModal falls back to projects[0].
    act(() => {
      useProjects.getState().setProjects([proj0]);
    });
    const revokeBtn = await within(settingsView.container).findByRole("button", {
      name: "Revoke github.com",
    });
    fireEvent.click(revokeBtn);
    expect(settingsClient.revokeEgressGrant).toHaveBeenCalledWith(proj0.id, "github.com");
    expect(await within(settingsView.container).findByRole("alert")).toHaveTextContent(
      "revoke failed",
    );
  });

  it("defers MessageList scroll restore until async lazy loadChat populates rows and resets stick on unsaved chats", () => {
    saveScroll("c_lazy", 240);
    // Initial render while lazy loadChat is still in flight (rows.length === 0).
    const { rerender } = render(
      <MessageList log={EMPTY_LOG} settled={{}} waitingSessions={new Set()} chatId="c_lazy" />,
    );
    const scroller = screen.getByLabelText("Messages");
    expect(scroller.scrollTop).toBe(0);

    // Rows arrive asynchronously -> scrollTop must now restore to 240.
    useEvents.getState().addUser("c_lazy", "u1", "loaded from disk");
    const loadedLog = useEvents.getState().logs.c_lazy ?? EMPTY_LOG;
    rerender(
      <MessageList log={loadedLog} settled={{}} waitingSessions={new Set()} chatId="c_lazy" />,
    );
    expect(scroller.scrollTop).toBe(240);

    // Switching to an unsaved chat must not keep c_lazy's restored state.
    useEvents.getState().addUser("c_fresh", "u2", "brand new chat");
    const freshLog = useEvents.getState().logs.c_fresh ?? EMPTY_LOG;
    Object.defineProperty(scroller, "scrollHeight", { value: 500, configurable: true });
    rerender(
      <MessageList log={freshLog} settled={{}} waitingSessions={new Set()} chatId="c_fresh" />,
    );
    expect(scroller.scrollTop).toBe(500);
  });

  it("clears RunningProcesses stopping state on resolve and isolates state across chat switches", async () => {
    useProcesses
      .getState()
      .set("c1", [
        { pid: 4100, toolCallId: "t1", command: "pnpm dev", started: new Date().toISOString() },
      ]);
    useProcesses
      .getState()
      .set("c2", [
        { pid: 4100, toolCallId: "t2", command: "pnpm test", started: new Date().toISOString() },
      ]);

    const stopDeferred = deferred<undefined>();
    const { rerender } = render(
      <RunningProcesses chatId="c1" onStop={() => stopDeferred.promise} />,
    );
    fireEvent.click(screen.getByRole("button", { name: "1 running process" }));
    fireEvent.click(screen.getByRole("button", { name: "Stop" }));
    expect(screen.getByRole("button", { name: "Stopping" })).toBeDisabled();

    // Even if the process stays alive after stop_process resolves, button must unlock in .finally().
    stopDeferred.resolve(undefined);
    await waitFor(() => expect(screen.getByRole("button", { name: "Stop" })).toBeEnabled());

    // Switching chats must close popover and not leak stopping/error state across chats.
    rerender(<RunningProcesses chatId="c2" onStop={() => undefined} />);
    expect(screen.queryByRole("dialog", { name: "Running processes" })).toBeNull();
  });

  it("syncs real project additions/removals in useMarketing without dropping edits and uses stable draft IDs", () => {
    // Starts on fallback defaults; even after editing a fallback draft, real projects arriving upgrade cleanly.
    useMarketing.getState().ensureInitialized([]);
    const fallbackDraft = useMarketing.getState().drafts[0];
    expect(fallbackDraft).toBeDefined();
    if (fallbackDraft) {
      useMarketing.getState().revise(fallbackDraft.id, { hook: "Fallback edit.", body: "Body." });
    }

    const p1 = team.projects[0] as ProjectMeta;
    const p2 = team.projects[1] as ProjectMeta;
    useMarketing.getState().ensureInitialized([p1]);
    expect(useMarketing.getState().projects.map((p) => p.id)).toEqual([p1.id]);

    // Edit & approve p1 X draft, add a custom folder, then add real p2 and remove p2 later.
    const xDraft = useMarketing
      .getState()
      .drafts.find((d) => d.projectId === p1.id && d.channel === "x");
    expect(xDraft?.id).toBe(`draft-${p1.id}-x`);
    if (xDraft) {
      useMarketing
        .getState()
        .revise(xDraft.id, { hook: "Real ship note.", body: "Concrete proof." });
      useMarketing.getState().approve(xDraft.id);
    }
    useMarketing.getState().addProjectFolder({ name: "Custom", path: "~/custom" });

    // Real project p2 added -> syncs in while keeping p1 approval & Custom folder.
    useMarketing.getState().ensureInitialized([p1, p2]);
    expect(useMarketing.getState().projects.map((p) => p.id)).toContain(p2.id);
    expect(useMarketing.getState().projects.some((p) => p.name === "Custom")).toBe(true);
    expect(
      useMarketing.getState().drafts.find((d) => d.projectId === p1.id && d.channel === "x")
        ?.status,
    ).toBe("approved");

    // Real project p2 removed -> removed from marketing while keeping p1 approval & Custom folder.
    useMarketing.getState().ensureInitialized([p1]);
    expect(useMarketing.getState().projects.map((p) => p.id)).not.toContain(p2.id);
    expect(useMarketing.getState().projects.some((p) => p.name === "Custom")).toBe(true);
    expect(
      useMarketing.getState().drafts.find((d) => d.projectId === p1.id && d.channel === "x")
        ?.status,
    ).toBe("approved");
  });

  it("prevents DeskImprovements double-apply and disables Make this a rule / Not now while applying", async () => {
    const weekReport: Report = {
      id: "rep_week_lock",
      kind: "report",
      period: "week",
      title: "Week of Dec 7",
      start: "2026-12-07T00:00:00Z",
      end: "2026-12-13T00:00:00Z",
      generated: "2026-12-13T00:00:00Z",
      markdown: "# Weekly",
      roles: [],
      lessons: [
        {
          id: "l_1",
          title: "Lesson 1",
          detail: "Detail 1",
          occurrences: 2,
          target: "hints.md",
          ruleDraft: "Rule 1",
        },
        {
          id: "l_2",
          title: "Lesson 2",
          detail: "Detail 2",
          occurrences: 2,
          target: "hints.md",
          ruleDraft: "Rule 2",
        },
      ],
    };
    useReports.getState().setReports([weekReport]);
    const applyDeferred = deferred<RuleDraft>();
    const applyRule = vi.fn(() => applyDeferred.promise);
    const client: CoreClient = {
      ...fixtureClient(team, { speed: 0 }),
      draftRule: vi.fn().mockResolvedValue({
        lessonId: "l_1",
        file: "hints.md",
        old: "a",
        new: "b",
        removed: [],
      }),
      applyRule,
    };

    render(<DeskImprovements client={client} />);
    const item1 = document.querySelector('[data-lesson="l_1"]') as HTMLElement;
    const item2 = document.querySelector('[data-lesson="l_2"]') as HTMLElement;
    fireEvent.click(within(item1).getByRole("button", { name: "Make this a rule" }));
    const approveBtn = await within(item1).findByRole("button", { name: "Approve change" });
    await waitFor(() => expect(approveBtn).toBeEnabled());

    // Double-click Approve synchronously -> only 1 applyRule call, Not now & Lesson 2 disabled.
    fireEvent.click(approveBtn);
    fireEvent.click(approveBtn);
    expect(applyRule).toHaveBeenCalledTimes(1);
    expect(within(item1).getByRole("button", { name: "Not now" })).toBeDisabled();
    expect(within(item2).getByRole("button", { name: "Make this a rule" })).toBeDisabled();

    applyDeferred.resolve({ lessonId: "l_1", file: "hints.md", old: "a", new: "b", removed: [] });
    await waitFor(() =>
      expect(within(item1).getByText("Rule added to the agent's hints")).toBeInTheDocument(),
    );
  });

  it("drops stale SettingsModal project loads and clears McpSection draft on project switch", async () => {
    const p0 = team.projects[0] as ProjectMeta;
    const p1 = team.projects[1] as ProjectMeta;
    useProjects.getState().setProjects([p0, p1]);

    const skillsA = deferred<SkillInfo[]>();
    const skillsB = deferred<SkillInfo[]>();
    const mcpA = deferred<McpServer[]>();
    const mcpB = deferred<McpServer[]>();
    const grantsA = deferred<EgressGrantList>();
    const grantsB = deferred<EgressGrantList>();

    const client: CoreClient = {
      ...fixtureClient(team, { speed: 0 }),
      listSkills: vi.fn((pid: string) => (pid === p0.id ? skillsA.promise : skillsB.promise)),
      mcpList: vi.fn((pid: string) => (pid === p0.id ? mcpA.promise : mcpB.promise)),
      egressGrants: vi.fn((pid: string) => (pid === p0.id ? grantsA.promise : grantsB.promise)),
    };

    render(<SettingsModal client={client} initial="skills" onClose={() => {}} />);
    const picker = screen.getByLabelText("Project") as HTMLSelectElement;
    // Switch from p0 to p1 while p0's listSkills is still in flight.
    fireEvent.change(picker, { target: { value: p1.id } });
    skillsB.resolve([{ name: "skill-b", source: "bundled" }]);
    expect(await screen.findByText("skill-b")).toBeInTheDocument();

    // Stale p0 response resolves AFTER p1 -> must NOT overwrite p1's list!
    skillsA.resolve([{ name: "stale-skill-a", source: "bundled" }]);
    await act(async () => {
      await Promise.resolve();
    });
    expect(screen.getByText("skill-b")).toBeInTheDocument();
    expect(screen.queryByText("stale-skill-a")).toBeNull();

    // Switch to MCP servers, open Add server draft on p1, then switch back to p0 -> draft clears!
    fireEvent.click(screen.getByRole("button", { name: "MCP servers" }));
    mcpB.resolve([]);
    mcpA.resolve([]);
    fireEvent.click(screen.getByRole("button", { name: "Add server" }));
    expect(screen.getByRole("region", { name: "Add server" })).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("Project"), { target: { value: p0.id } });
    expect(screen.queryByRole("region", { name: "Add server" })).toBeNull();

    // With 0 projects, Add server is disabled.
    act(() => {
      useProjects.getState().setProjects([]);
    });
    expect(screen.getByRole("button", { name: "Add server" })).toBeDisabled();
    grantsA.resolve({ always: [], session: [] });
    grantsB.resolve({ always: [], session: [] });
  });

  it("flushes restore on pagehide/visibilitychange, tracks ChatHeader compaction per chat, and finds late 1-char basename matches on 20k paths", async () => {
    // 1. WKWebView pagehide & visibilitychange flush.
    vi.useFakeTimers();
    try {
      const off = restoreView(["c1"]);
      saveScroll("c1", 555);
      expect(loadSaved()?.scroll?.c1).not.toBe(555);
      window.dispatchEvent(new Event("pagehide"));
      expect(loadSaved()?.scroll?.c1).toBe(555);

      saveScroll("c1", 777);
      Object.defineProperty(document, "visibilityState", { value: "hidden", configurable: true });
      document.dispatchEvent(new Event("visibilitychange"));
      expect(loadSaved()?.scroll?.c1).toBe(777);
      off();
    } finally {
      Object.defineProperty(document, "visibilityState", { value: "visible", configurable: true });
      vi.useRealTimers();
    }

    // 2. ChatHeader compactingRef Set tracks independent chats across switches.
    const c1Deferred = deferred<undefined>();
    const makeChat = (id: string): ChatMeta => ({
      id,
      projectId: "p1",
      title: id,
      created: "2026-12-13T00:00:00Z",
      updated: "2026-12-13T00:00:00Z",
      running: false,
      pendingApprovals: 0,
      imported: false,
      autoMode: false,
    });
    const compact1 = vi.fn(() => c1Deferred.promise);
    const compact2 = vi.fn().mockResolvedValue(undefined);
    const { rerender } = render(
      <ChatHeader
        chat={makeChat("c1")}
        projectName="P1"
        usage={{ used: 5000, size: 100000 }}
        running={false}
        panelOpen={false}
        onRename={() => {}}
        onCompact={compact1}
        onTogglePanel={() => {}}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Compact" }));
    expect(screen.getByRole("button", { name: "Compacting" })).toBeDisabled();

    // Switch to c2: Compact is enabled for c2 while c1 is still compacting.
    rerender(
      <ChatHeader
        chat={makeChat("c2")}
        projectName="P1"
        usage={{ used: 5000, size: 100000 }}
        running={false}
        panelOpen={false}
        onRename={() => {}}
        onCompact={compact2}
        onTogglePanel={() => {}}
      />,
    );
    expect(screen.getByRole("button", { name: "Compact" })).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: "Compact" }));
    expect(compact2).toHaveBeenCalledTimes(1);

    // Switch back to c1: still locked until c1Deferred resolves.
    rerender(
      <ChatHeader
        chat={makeChat("c1")}
        projectName="P1"
        usage={{ used: 5000, size: 100000 }}
        running={false}
        panelOpen={false}
        onRename={() => {}}
        onCompact={compact1}
        onTogglePanel={() => {}}
      />,
    );
    expect(screen.getByRole("button", { name: "Compacting" })).toBeDisabled();
    c1Deferred.resolve(undefined);
    await waitFor(() => expect(screen.getByRole("button", { name: "Compact" })).toBeEnabled());

    // 3. LOW #11: 20,000-path fuzzyFilter finds exact 1-2 char basename match at index 19,999.
    const paths: string[] = [];
    for (let i = 0; i < 19_999; i++) {
      paths.push(`packages/ab-long-folder-${i}/nested/sub/item-${i}.ts`);
    }
    paths.push("src/ab");
    expect(fuzzyFilter(paths, "ab")[0]).toBe("src/ab");
  });
});
