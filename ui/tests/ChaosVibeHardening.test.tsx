import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Approval,
  ChatHistory,
  ChatMeta,
  CoreEvent,
  Escalation,
  ProjectMeta,
  ToolCall,
} from "../src/core/types.gen";
import type { Timeline } from "../src/core/timeline";
import type { ChatLog } from "../src/stores/events";
import { buildAgents } from "../src/lib/agents";
import { buildGraph } from "../src/lib/graph";
import { fuzzyFilter } from "../src/lib/fuzzy";
import { indexChatsByProject } from "../src/stores/chats";
import { resetStores } from "../src/stores/reset";

const invokeMock = vi.fn();
const listenMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: (...args: unknown[]) => listenMock(...args),
}));

const { tauriClient } = await import("../src/core/tauriClient");
const { CoreError } = await import("../src/core/client");
const { applyEvent, applyUserPrompt } = await import("../src/core/dispatch");
const { fixtureClient } = await import("../src/core/fixtureClient");
const { Main } = await import("../src/screens/Main");
const { ChatHeader } = await import("../src/components/ChatHeader");
const { EgressPrompt, submitEgressAnswer } = await import("../src/components/EgressPrompt");
const { EscalationCard } = await import("../src/components/EscalationCard");
const { INPUT_LOCK_MS } = await import("../src/components/ApprovalCard");
const { useApprovals, knownApprovalCount, lookupSettled } = await import("../src/stores/approvals");
const { useChats } = await import("../src/stores/chats");
const { useEvents } = await import("../src/stores/events");
const { useMarketing, marketingDraftKey } = await import("../src/stores/marketing");
const { useProcesses } = await import("../src/stores/processes");
const { useProjects } = await import("../src/stores/projects");
const { pruneAllChats, pruneAllProjects } = await import("../src/stores/prune");
const { flushRestore, restoreView, saveScroll, savedScrollKeys } =
  await import("../src/stores/restore");
const { useTerminals } = await import("../src/stores/terminals");
const { useUi } = await import("../src/stores/ui");

/** Deterministic PRNG (Mulberry32). */
function mulberry32(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function pick<T>(rng: () => number, list: readonly T[]): T {
  return list[Math.floor(rng() * list.length)] as T;
}

function must<T>(value: T | undefined, label = "value"): T {
  if (value === undefined) throw new Error(`Expected defined ${label}`);
  return value;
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

function deferredVoid() {
  let resolve!: () => void;
  let reject!: (err: unknown) => void;
  const promise = new Promise<void>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

/** Adversarial payloads: 52-char boundary, control chars, Unicode, XSS, SQLi, path traversal, null bytes. */
const ADVERSARIAL_STRINGS = [
  "A".repeat(52),
  `proj-${"x".repeat(47)}`,
  "alpha\u0000null\u0007bell\u001b[31mred\r\nline2\u202ertl",
  "🚀🔥日本語プロジェクト\u0301 — Ω≈ç√∫˜µ≤≥÷",
  "<script>alert('xss')</script>",
  `<img src=x onerror="window.__xss=1">`,
  "javascript:alert(document.cookie)",
  "' OR '1'='1'; DROP TABLE projects;--",
  `" UNION SELECT secret FROM keychain WHERE '1'='1`,
  "../../etc/passwd",
  "..\\..\\windows\\system32\\cmd.exe",
  "%2e%2e%2f%2e%2e%2fetc%2fshadow",
  "/safe/root\u0000/../../etc/passwd",
  "Normal Project Name",
] as const;

function makeProject(id: string, name: string, root: string, missing = false): ProjectMeta {
  return { id, name, root, missing, autoModeDefault: false };
}

function makeChat(id: string, projectId: string, title: string, idx: number): ChatMeta {
  const ts = `2026-12-13T00:${String(Math.floor(idx / 60) % 60).padStart(2, "0")}:${String(idx % 60).padStart(2, "0")}Z`;
  return {
    id,
    projectId,
    title,
    created: ts,
    updated: ts,
    running: false,
    pendingApprovals: 0,
    imported: false,
    autoMode: false,
  };
}

function makeToolCall(
  id: string,
  sessionId: string,
  parentId?: string,
  command = "echo ok",
): ToolCall {
  return {
    id,
    sessionId,
    parentId,
    tool: "shell",
    extension: "developer",
    category: "command",
    args: { command },
    workingDir: "/workspace/safe",
  };
}

function makeApproval(id: string, toolCallId: string, sessionId = "s_main"): Approval {
  return {
    id,
    toolCallId,
    sessionId,
    kind: "shell",
    risk: "normal",
    tool: "shell",
    extension: "developer",
    args: { command: "ls" },
    reason: "Run command",
    summary: "ls",
    preview: {},
    writtenFiles: [],
    options: [
      { id: "allow_once", label: "Allow once", kind: "allow_once" },
      { id: "deny", label: "Deny", kind: "deny" },
    ],
  };
}

function makeEscalation(id: string, title: string): Escalation {
  return {
    id,
    title,
    failed: "Exceeded guardrail",
    evidence: { command: "npm test", exitCode: 1, lines: ["FAIL"] },
    tried: ["Retry 1"],
    recommendation: "Adjust budget",
    agent: { sessionId: "s_main", role: "lead" },
    options: [
      { id: "approve", label: "Approve", kind: "approve" },
      { id: "reply", label: "Reply", kind: "reply" },
      { id: "stop", label: "Stop", kind: "stop" },
    ],
  };
}

/** Verifies zero parent-child cycles, zero duplicate children, and disjoint top-level vs nested tools. */
function assertAcyclicEventLog(seed: number, chatId: string, log: ChatLog): void {
  const topTools = new Set<string>();
  for (const item of log.items) {
    if (item.kind === "tool") {
      if (topTools.has(item.id)) {
        throw new Error(`seed ${seed} chat ${chatId}: duplicate top-level tool item ${item.id}`);
      }
      topTools.add(item.id);
    }
  }

  // 1. Check children adjacency for cycles, duplicates, self-loops, and top-level overlap.
  const childOwners = new Map<string, string>();
  for (const [id, tool] of Object.entries(log.tools)) {
    const seenChild = new Set<string>();
    for (const childId of tool.children) {
      if (childId === id) {
        throw new Error(`seed ${seed} chat ${chatId}: self-loop in children of ${id}`);
      }
      if (seenChild.has(childId)) {
        throw new Error(`seed ${seed} chat ${chatId}: duplicate child ${childId} under ${id}`);
      }
      seenChild.add(childId);
      if (childOwners.has(childId)) {
        throw new Error(
          `seed ${seed} chat ${chatId}: child ${childId} owned by both ${childOwners.get(childId)} and ${id}`,
        );
      }
      childOwners.set(childId, id);
      if (topTools.has(childId)) {
        throw new Error(`seed ${seed} chat ${chatId}: reparented child ${childId} still in items`);
      }
    }
  }

  // DFS cycle detection over children graph.
  const state = new Map<string, 1 | 2>();
  const dfsChildren = (node: string) => {
    state.set(node, 1);
    const t = log.tools[node];
    if (t) {
      for (const c of t.children) {
        const st = state.get(c);
        if (st === 1) {
          throw new Error(`seed ${seed} chat ${chatId}: children cycle involving ${node} -> ${c}`);
        }
        if (!st) dfsChildren(c);
      }
    }
    state.set(node, 2);
  };
  for (const id of Object.keys(log.tools)) {
    if (!state.has(id)) dfsChildren(id);
  }

  // 2. Check parentId chain for cycles.
  for (const [id, tool] of Object.entries(log.tools)) {
    const visited = new Set<string>([id]);
    let cur = tool.call.parentId;
    while (cur) {
      if (visited.has(cur)) {
        throw new Error(`seed ${seed} chat ${chatId}: parentId cycle starting at ${id} -> ${cur}`);
      }
      visited.add(cur);
      cur = log.tools[cur]?.call.parentId;
    }
  }
}

/** Verifies zero orphaned entries across ALL stores after pruning. */
function assertZeroOrphans(
  seed: number,
  liveProjectIds: ReadonlySet<string>,
  liveChatIds: ReadonlySet<string>,
): void {
  const projState = useProjects.getState();
  const seenProjectIds = new Set<string>();
  for (const p of projState.projects) {
    if (!liveProjectIds.has(p.id)) {
      throw new Error(`seed ${seed}: orphaned project in useProjects.projects: ${p.id}`);
    }
    if (seenProjectIds.has(p.id)) {
      throw new Error(`seed ${seed}: duplicate project id in useProjects.projects: ${p.id}`);
    }
    seenProjectIds.add(p.id);
  }
  for (const pid of Object.keys(projState.trees)) {
    if (!liveProjectIds.has(pid)) throw new Error(`seed ${seed}: orphaned tree ${pid}`);
  }
  for (const pid of Object.keys(projState.collapsed)) {
    if (!liveProjectIds.has(pid)) throw new Error(`seed ${seed}: orphaned collapsed ${pid}`);
  }

  const chatState = useChats.getState();
  if (chatState.selectedChatId && !liveChatIds.has(chatState.selectedChatId)) {
    throw new Error(`seed ${seed}: orphaned selectedChatId ${chatState.selectedChatId}`);
  }
  for (const mapName of [
    "chats",
    "running",
    "usage",
    "lastStop",
    "lastEvent",
    "turnStartedAt",
  ] as const) {
    for (const cid of Object.keys(chatState[mapName])) {
      if (!liveChatIds.has(cid)) {
        throw new Error(`seed ${seed}: orphaned useChats.${mapName}[${cid}]`);
      }
    }
  }

  const eventState = useEvents.getState();
  for (const [cid, log] of Object.entries(eventState.logs)) {
    if (!liveChatIds.has(cid)) throw new Error(`seed ${seed}: orphaned useEvents.logs[${cid}]`);
    assertAcyclicEventLog(seed, cid, log);
  }

  const apprState = useApprovals.getState();
  let expectedPending = 0;
  for (const [cid, queue] of Object.entries(apprState.queues)) {
    if (!liveChatIds.has(cid)) throw new Error(`seed ${seed}: orphaned approvals queue ${cid}`);
    expectedPending += queue.length;
  }
  if (knownApprovalCount() !== expectedPending) {
    throw new Error(
      `seed ${seed}: knownApprovalCount=${knownApprovalCount()} != expectedPending=${expectedPending}`,
    );
  }
  const liveApprovalIds = new Set(
    Object.values(apprState.queues)
      .flat()
      .map((a) => a.id),
  );
  for (const aid of Object.keys(apprState.requestedAt)) {
    if (!liveApprovalIds.has(aid)) {
      throw new Error(`seed ${seed}: orphaned requestedAt[${aid}]`);
    }
  }
  for (const key of Object.keys(apprState.settled)) {
    const colon = key.indexOf(":");
    const cid = colon >= 0 ? key.slice(0, colon) : key;
    if (!liveChatIds.has(cid)) {
      throw new Error(`seed ${seed}: orphaned settled[${key}]`);
    }
  }
  for (const eg of apprState.egress) {
    if (!liveChatIds.has(eg.chatId)) {
      throw new Error(`seed ${seed}: orphaned egress for chat ${eg.chatId}`);
    }
  }
  for (const esc of apprState.escalations) {
    if (!liveChatIds.has(esc.chatId)) {
      throw new Error(`seed ${seed}: orphaned escalation for chat ${esc.chatId}`);
    }
  }
  for (const [eid, cid] of Object.entries(apprState.escalationChatById)) {
    if (!liveChatIds.has(cid)) {
      throw new Error(`seed ${seed}: orphaned escalationChatById[${eid}] -> ${cid}`);
    }
  }
  for (const eid of Object.keys(apprState.escalationById)) {
    if (!(eid in apprState.escalationChatById)) {
      throw new Error(`seed ${seed}: orphaned escalationById[${eid}]`);
    }
  }
  for (const eid of Object.keys(apprState.escalationAnswers)) {
    if (!(eid in apprState.escalationChatById)) {
      throw new Error(`seed ${seed}: orphaned escalationAnswers[${eid}]`);
    }
  }

  const procState = useProcesses.getState();
  for (const cid of Object.keys(procState.byChat)) {
    if (!liveChatIds.has(cid)) throw new Error(`seed ${seed}: orphaned processes[${cid}]`);
  }

  const uiState = useUi.getState();
  for (const pid of Object.keys(uiState.modes)) {
    if (!liveProjectIds.has(pid)) throw new Error(`seed ${seed}: orphaned ui.modes[${pid}]`);
  }
  for (const cid of Object.keys(uiState.closedIn)) {
    if (!liveChatIds.has(cid)) throw new Error(`seed ${seed}: orphaned ui.closedIn[${cid}]`);
  }
  for (const cid of Object.keys(uiState.autoOpened)) {
    if (!liveChatIds.has(cid)) throw new Error(`seed ${seed}: orphaned ui.autoOpened[${cid}]`);
  }
  for (const cid of Object.keys(uiState.drafts)) {
    if (!liveChatIds.has(cid)) throw new Error(`seed ${seed}: orphaned ui.drafts[${cid}]`);
  }

  const termState = useTerminals.getState();
  const liveTabIds = new Set<string>();
  for (const tab of termState.tabs) {
    if (!liveProjectIds.has(tab.projectId)) {
      throw new Error(`seed ${seed}: orphaned terminal tab ${tab.id} for project ${tab.projectId}`);
    }
    liveTabIds.add(tab.id);
  }
  if (termState.active && !liveTabIds.has(termState.active)) {
    throw new Error(`seed ${seed}: orphaned active terminal ${termState.active}`);
  }
  for (const [pid, tid] of Object.entries(termState.activeByProject)) {
    if (!liveProjectIds.has(pid)) {
      throw new Error(`seed ${seed}: orphaned activeByProject[${pid}]`);
    }
    if (tid && !liveTabIds.has(tid)) {
      throw new Error(`seed ${seed}: orphaned activeByProject[${pid}] -> ${tid}`);
    }
  }
  for (const tid of Object.keys(termState.output)) {
    if (!liveTabIds.has(tid)) throw new Error(`seed ${seed}: orphaned terminal output[${tid}]`);
  }
  for (const tid of Object.keys(termState.lastRun)) {
    if (!liveTabIds.has(tid)) throw new Error(`seed ${seed}: orphaned terminal lastRun[${tid}]`);
  }

  for (const cid of savedScrollKeys()) {
    if (!liveChatIds.has(cid)) throw new Error(`seed ${seed}: orphaned restore scroll[${cid}]`);
  }

  // Marketing store uniqueness + no orphaned non-custom projects.
  const mkt = useMarketing.getState();
  if (mkt.initialized) {
    const seenMkt = new Set<string>();
    for (const p of mkt.projects) {
      if (seenMkt.has(p.id)) {
        throw new Error(`seed ${seed}: duplicate marketing project ${p.id}`);
      }
      seenMkt.add(p.id);
      if (!liveProjectIds.has(p.id) && !mkt.customFolderIds[p.id]) {
        throw new Error(`seed ${seed}: orphaned marketing project ${p.id}`);
      }
    }
    for (const [k, d] of Object.entries(mkt.preserved)) {
      if (!seenMkt.has(d.projectId)) {
        throw new Error(`seed ${seed}: orphaned marketing preserved[${k}]`);
      }
    }
    for (const d of mkt.drafts) {
      if (!seenMkt.has(d.projectId)) {
        throw new Error(`seed ${seed}: orphaned marketing draft ${d.id} for ${d.projectId}`);
      }
    }
  }
}

/** Runs one complete adversarial chaos seed across all integrated AB-301/302/303 subsystems. */
async function runChaosSeed(seed: number): Promise<void> {
  resetStores();
  invokeMock.mockReset();
  listenMock.mockReset();
  const setItemSpy = vi.spyOn(Storage.prototype, "setItem");

  try {
    const rng = mulberry32(seed);
    // Every 25th seed tests full 100-project scale; other seeds vary between 4 and 30 projects.
    const projectCount = seed % 25 === 0 ? 100 : 4 + Math.floor(rng() * 20);

    const liveProjects = new Map<string, ProjectMeta>();
    const liveChats = new Map<string, ChatMeta>();
    const draftOracle = new Map<string, string>();
    const preservedMarketingOracle = new Map<
      string,
      { projectId: string; hook: string; body: string; status: string }
    >();

    for (let i = 0; i < projectCount; i++) {
      const pid = `p_${seed}_${i}`;
      const name =
        i % 3 === 0
          ? pick(rng, ADVERSARIAL_STRINGS)
          : `Project ${i} ${pick(rng, ADVERSARIAL_STRINGS).slice(0, 12)}`;
      const root = i % 5 === 0 ? `/ws/${pick(rng, ADVERSARIAL_STRINGS)}` : `/ws/${pid}`;
      liveProjects.set(pid, makeProject(pid, name, root, rng() < 0.1));
    }

    // Intentionally inject a duplicate project ID on every even seed to verify deduplication.
    const initialProjectList = [...liveProjects.values()];
    if (seed % 2 === 0 && initialProjectList.length > 0) {
      const dup = must(initialProjectList[0], "initialProject");
      initialProjectList.push({ ...dup, name: `${dup.name} (dup-updated)` });
      liveProjects.set(dup.id, { ...dup, name: `${dup.name} (dup-updated)` });
    }
    useProjects.getState().setProjects(initialProjectList);

    // Create 1-3 chats per active project (cap initial chats to keep 500 seeds brisk).
    const activeProjectIds = [...liveProjects.keys()];
    const maxInitChats = Math.min(activeProjectIds.length * 2, 24);
    let chatCounter = 0;
    for (let i = 0; i < maxInitChats; i++) {
      const pid = must(activeProjectIds[i % activeProjectIds.length], "activeProjectId");
      const cid = `c_${seed}_${chatCounter++}`;
      const title = pick(rng, ADVERSARIAL_STRINGS);
      liveChats.set(cid, makeChat(cid, pid, title, chatCounter));
    }
    useChats.getState().setChats([...liveChats.values()]);

    // Verify O(C) indexChatsByProject handles adversarial titles cleanly.
    const indexed = indexChatsByProject(useChats.getState().chats);
    let totalIndexed = 0;
    for (const bucket of indexed.values()) totalIndexed += bucket.length;
    expect(totalIndexed).toBe(liveChats.size);

    // Initialize restoreView and verify draft keystrokes NEVER write localStorage.
    const offRestore = restoreView([...liveChats.keys()]);
    setItemSpy.mockClear();

    // Initialize marketing store from real projects and edit/approve some drafts.
    const mktProjectsSeed = useProjects.getState().projects.slice(0, 6);
    useMarketing.getState().ensureInitialized(mktProjectsSeed);
    const firstDrafts = useMarketing.getState().drafts.slice(0, 3);
    for (let idx = 0; idx < firstDrafts.length; idx++) {
      const d = must(firstDrafts[idx], "firstDraft");
      const clean = idx % 2 === 0;
      const hook = clean
        ? `Shipped build ${seed} across ${projectCount} projects with zero leaks.`
        : `Hook-${seed}-${pick(rng, ADVERSARIAL_STRINGS)}`;
      const body = clean
        ? `Verified 500 deterministic runs on ${d.projectId} with sub-millisecond isolation.`
        : `Body-${seed}-${pick(rng, ADVERSARIAL_STRINGS)}`;
      useMarketing.getState().revise(d.id, { hook, body });
      const revised = must(
        useMarketing.getState().drafts.find((x) => x.id === d.id),
        "revisedDraft",
      );
      if (revised.qualityReport.passed && rng() < 0.7) {
        useMarketing.getState().approve(d.id);
      } else if (!revised.qualityReport.passed) {
        expect(() => useMarketing.getState().approve(d.id)).toThrow(/No-Slop Quality Gate/);
      }
      const updated = must(
        useMarketing.getState().drafts.find((x) => x.id === d.id),
        "updatedDraft",
      );
      preservedMarketingOracle.set(marketingDraftKey(updated.projectId, updated.channel), {
        projectId: updated.projectId,
        hook: updated.hook,
        body: updated.body,
        status: updated.status,
      });
    }

    // StrictMode + lazy loadChat + live event buffering + sendPrompt deduplication race!
    const chatIdsList = [...liveChats.keys()];
    const raceChatId = must(chatIdsList[0], "raceChatId");
    const listeners: Array<(msg: { payload: CoreEvent }) => void> = [];
    listenMock.mockImplementation((_ev: string, cb: (msg: { payload: CoreEvent }) => void) => {
      listeners.push(cb);
      return Promise.resolve(() => {
        const idx = listeners.indexOf(cb);
        if (idx >= 0) listeners.splice(idx, 1);
      });
    });

    const load1 = deferred<ChatHistory | null>();
    const load2 = deferred<ChatHistory | null>();
    let loadCalls = 0;
    const shouldFailFirstLoad = seed % 5 === 0;
    const mount1ResolvesFirst = seed % 2 === 1;
    const startupPrompt = `Startup-${seed}-${pick(rng, ADVERSARIAL_STRINGS)}`;

    invokeMock.mockImplementation((cmd: string, args: Record<string, unknown>) => {
      if (cmd === "load_chat" && args.chatId === raceChatId) {
        loadCalls += 1;
        return loadCalls === 1 ? load1.promise : load2.promise;
      }
      if (cmd === "send_prompt") return Promise.resolve(null);
      if (cmd === "answer_escalation") return Promise.resolve(null);
      if (cmd === "answer_approval") return Promise.resolve(null);
      if (cmd === "answer_egress") {
        if (seed % 3 === 0) return Promise.reject({ code: "cancelled", message: "Cancelled" });
        if (seed % 3 === 1) return Promise.reject({ code: "egress_denied", message: "Denied" });
        return Promise.resolve(null);
      }
      return Promise.resolve(null);
    });

    const client = tauriClient();
    const handlers = { event: applyEvent, userPrompt: applyUserPrompt };
    const off1 = client.subscribe(handlers);
    void client.loadChat(raceChatId);
    await Promise.resolve();
    await Promise.resolve();

    // Unmount mount 1 mid-load (StrictMode).
    off1();

    // Mount 2 subscribes without re-calling loadChat; pendingChats must resume it!
    const off2 = client.subscribe(handlers);
    await Promise.resolve();
    await Promise.resolve();

    // Send a live startup prompt while load_chat #2 is still in flight.
    await client.sendPrompt(raceChatId, startupPrompt);

    // Emit live events while load_chat is in flight (must buffer until history replays!).
    const liveEvent: CoreEvent = {
      type: "assistant_delta",
      chatId: raceChatId,
      messageId: `m_live_${seed}`,
      text: `Live-${pick(rng, ADVERSARIAL_STRINGS)}`,
    };
    const dupEvent: CoreEvent = {
      type: "assistant_message",
      chatId: raceChatId,
      messageId: `m_hist_${seed}`,
      text: "Persisted reply",
    };

    const emitToAll = (ev: CoreEvent) => {
      for (const cb of [...listeners]) cb({ payload: ev });
    };

    const resolveMount1 = async () => {
      if (shouldFailFirstLoad) load1.resolve(null);
      else {
        load1.resolve({
          chatId: raceChatId,
          unreadable: 0,
          entries: [{ kind: "user", text: "STALE_MOUNT_1_MUST_NOT_APPEAR" }],
        });
      }
      await Promise.resolve();
      await Promise.resolve();
    };

    const resolveMount2 = async () => {
      load2.resolve({
        chatId: raceChatId,
        unreadable: seed % 7 === 0 ? 1 : 0,
        entries: [
          { kind: "user", text: "Older history prompt" },
          { kind: "user", text: startupPrompt },
          { kind: "event", event: dupEvent },
        ],
      });
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    };

    if (mount1ResolvesFirst) {
      await resolveMount1();
      // Live events arrive AFTER mount 1 settles, while mount 2 is STILL in flight!
      // Identity-guarded liveBuffers MUST keep mount 2's buffer intact!
      emitToAll(dupEvent);
      emitToAll(liveEvent);
      await resolveMount2();
    } else {
      emitToAll(dupEvent);
      emitToAll(liveEvent);
      await resolveMount2();
      await resolveMount1();
    }

    // Verify StrictMode + dedup invariants on raceChatId!
    const raceLog = useEvents.getState().logs[raceChatId];
    expect(raceLog).toBeDefined();
    const userItems = (raceLog?.items ?? []).filter((i) => i.kind === "user");
    expect(userItems.filter((i) => i.text === startupPrompt)).toHaveLength(1);
    expect(userItems.filter((i) => i.text === "Older history prompt")).toHaveLength(1);
    expect(userItems.filter((i) => i.text === "STALE_MOUNT_1_MUST_NOT_APPEAR")).toHaveLength(0);
    const liveAsst = (raceLog?.items ?? []).filter(
      (i) => i.kind === "assistant" && i.id === `m_live_${seed}`,
    );
    expect(liveAsst).toHaveLength(1);
    const histAsst = (raceLog?.items ?? []).filter(
      (i) => i.kind === "assistant" && i.id === `m_hist_${seed}`,
    );
    expect(histAsst).toHaveLength(1);

    // Run 35 randomized adversarial interleaving steps for this seed.
    let toolSeq = 0;
    let apprSeq = 0;
    let escSeq = 0;
    let tabSeq = 0;

    // Scenario A (every 10th seed): load_chat fails (returns null) -> buffers live events -> does NOT poison loadedChats -> retry succeeds!
    if (seed % 10 === 0 && chatIdsList.length > 1) {
      const retryCid = must(chatIdsList[1], "retryCid");
      const retryLoad1 = deferred<ChatHistory | null>();
      const retryLoad2 = deferred<ChatHistory | null>();
      let retryCalls = 0;
      const origImpl = invokeMock.getMockImplementation();
      invokeMock.mockImplementation((cmd: string, args: Record<string, unknown>) => {
        if (cmd === "load_chat" && args.chatId === retryCid) {
          retryCalls += 1;
          return retryCalls === 1 ? retryLoad1.promise : retryLoad2.promise;
        }
        return origImpl ? origImpl(cmd, args) : Promise.resolve(null);
      });

      const pFail = client.loadChat(retryCid);
      emitToAll({
        type: "assistant_delta",
        chatId: retryCid,
        messageId: `m_retry_live_${seed}`,
        text: "during-fail",
      });
      retryLoad1.resolve(null);
      await pFail;
      // Live event delivered even on failed load_chat!
      expect(
        (useEvents.getState().logs[retryCid]?.items ?? []).some(
          (i) => i.kind === "assistant" && i.id === `m_retry_live_${seed}`,
        ),
      ).toBe(true);

      // Retry loadChat MUST invoke load_chat again (loadedChats was NOT poisoned).
      const pOk = client.loadChat(retryCid);
      retryLoad2.resolve({
        chatId: retryCid,
        unreadable: 0,
        entries: [{ kind: "user", text: "retry-recovered-prompt" }],
      });
      await pOk;
      expect(retryCalls).toBe(2);
      expect(
        (useEvents.getState().logs[retryCid]?.items ?? []).some(
          (i) => i.kind === "user" && i.text === "retry-recovered-prompt",
        ),
      ).toBe(true);
    }

    // Scenario B (every 15th seed): custom marketing folder + preserved draft must survive real project pruning & resync!
    let customFolderId: string | null = null;
    if (seed % 15 === 0) {
      useMarketing.getState().addProjectFolder({
        name: `Custom Vault ${seed}`,
        path: `/custom/vault-${seed}`,
      });
      const added = must(useMarketing.getState().projects.at(-1), "customFolder");
      customFolderId = added.id;
      const customDraft = useMarketing
        .getState()
        .drafts.find((d) => d.projectId === customFolderId);
      if (customDraft) {
        const hook = `Shipped custom release ${seed} with 100 verified tests.`;
        const body = `Measured 0 regressions across all 500 chaos runs on ${customFolderId}.`;
        useMarketing.getState().revise(customDraft.id, { hook, body });
        useMarketing.getState().approve(customDraft.id);
        const updated = must(
          useMarketing.getState().drafts.find((x) => x.id === customDraft.id),
          "customUpdatedDraft",
        );
        preservedMarketingOracle.set(marketingDraftKey(updated.projectId, updated.channel), {
          projectId: updated.projectId,
          hook: updated.hook,
          body: updated.body,
          status: updated.status,
        });
      }
    }

    for (let step = 0; step < 35; step++) {
      const action = Math.floor(rng() * 11);
      const curPids = [...liveProjects.keys()];
      const curCids = [...liveChats.keys()];
      if (curPids.length === 0 || curCids.length === 0) break;

      if (action === 0) {
        // Rapid draft keystrokes + chat switching -> ZERO localStorage writes!
        const cid = pick(rng, curCids);
        const draft = pick(rng, ADVERSARIAL_STRINGS);
        flushRestore();
        const writesBefore = setItemSpy.mock.calls.length;
        useUi.getState().setDraft(cid, draft);
        useUi.getState().setDraft(cid, draft + "!");
        flushRestore();
        expect(setItemSpy.mock.calls.length).toBe(writesBefore);
        draftOracle.set(cid, draft + "!");
      } else if (action === 1) {
        // Adversarial subagent reparenting & cycle attacks in useEvents!
        const cid = pick(rng, curCids);
        const aId = `t_${seed}_${++toolSeq}`;
        const bId = `t_${seed}_${++toolSeq}`;
        const cId = `t_${seed}_${++toolSeq}`;
        const sA = `sub_${aId}`;
        const sB = `sub_${bId}`;

        // Out-of-order child arrives BEFORE parent delegate claims subagentSessionId.
        useEvents
          .getState()
          .addToolCall(cid, makeToolCall(bId, sA, undefined, pick(rng, ADVERSARIAL_STRINGS)));
        useEvents.getState().addToolCall(cid, makeToolCall(aId, "main", undefined, "delegate A"));
        useEvents.getState().updateTool(cid, aId, { status: "in_progress", subagentSessionId: sA });

        // Self-loop attack: aId claims its own sessionId.
        useEvents
          .getState()
          .updateTool(cid, aId, { status: "in_progress", subagentSessionId: "main" });

        // 3-node cycle attack: A -> B -> C -> A.
        useEvents.getState().addToolCall(cid, makeToolCall(cId, sB, bId, "nested C"));
        useEvents.getState().updateTool(cid, bId, { status: "in_progress", subagentSessionId: sB });
        useEvents
          .getState()
          .updateTool(cid, cId, { status: "in_progress", subagentSessionId: "main" });
        useEvents.getState().updateTool(cid, cId, { status: "in_progress", subagentSessionId: sA });

        // Build agents + graph over adversarial cyclic attempts: must never infinite-loop or throw!
        const log = must(useEvents.getState().logs[cid], "chatLog");
        assertAcyclicEventLog(seed, cid, log);
        const agents = buildAgents(log, []);
        const graph = buildGraph(agents);
        expect(graph.nodes.length).toBeGreaterThanOrEqual(0);
      } else if (action === 2) {
        // Colliding toolCallId approvals across two distinct chats!
        const c1 = pick(rng, curCids);
        const c2 =
          curCids.length > 1 ? must(curCids[(curCids.indexOf(c1) + 1) % curCids.length], "c2") : c1;
        const sharedToolId = `shared_tool_${step}`;
        const a1 = `appr_${seed}_${++apprSeq}`;
        const a2 = `appr_${seed}_${++apprSeq}`;
        useApprovals.getState().request(c1, makeApproval(a1, sharedToolId));
        if (c2 !== c1) {
          useApprovals.getState().request(c2, makeApproval(a2, sharedToolId));
          useApprovals.getState().resolve(c1, a1, "allow_once", "user");
          expect(lookupSettled(useApprovals.getState().settled, sharedToolId, c1)?.decision).toBe(
            "allow_once",
          );
          // Must NOT leak c1's settlement onto c2!
          expect(lookupSettled(useApprovals.getState().settled, sharedToolId, c2)).toBeUndefined();
          if (rng() < 0.6) {
            useApprovals.getState().resolve(c2, a2, "deny", "policy");
          }
        } else {
          useApprovals.getState().resolve(c1, a1, "allow_once", "user");
        }
      } else if (action === 3) {
        // Escalation requested + live answer (with adversarial reply text) or left pending.
        const cid = pick(rng, curCids);
        const eid = `esc_${seed}_${++escSeq}`;
        const esc = makeEscalation(eid, pick(rng, ADVERSARIAL_STRINGS));
        emitToAll({ type: "escalation_requested", chatId: cid, escalation: esc });
        if (rng() < 0.6) {
          await client.answerEscalation(cid, eid, "reply", pick(rng, ADVERSARIAL_STRINGS));
          emitToAll({
            type: "escalation_resolved",
            chatId: cid,
            escalationId: eid,
            answer: "reply",
            text: "ok",
          });
        }
      } else if (action === 4) {
        // Egress request + cancelled vs hard error vs success!
        const cid = pick(rng, curCids);
        const reqId = `eg_${seed}_${step}`;
        useApprovals.getState().addEgress({
          requestId: reqId,
          chatId: cid,
          host: "api.example.com",
          port: 443,
          command: "curl https://api.example.com",
          toolCallId: `tc_${step}`,
        });
        const drop = useApprovals.getState().dropEgress;
        let caught: unknown = null;
        try {
          await submitEgressAnswer(client, reqId, "once", drop);
        } catch (err: unknown) {
          caught = err;
        }
        if (seed % 3 === 0) {
          // cancelled: resolves silently, keeps card open!
          expect(caught).toBeNull();
          expect(useApprovals.getState().egress.some((e) => e.requestId === reqId)).toBe(true);
        } else if (seed % 3 === 1) {
          // hard error: throws CoreError, keeps card open!
          expect(caught).toBeInstanceOf(CoreError);
          expect(useApprovals.getState().egress.some((e) => e.requestId === reqId)).toBe(true);
        } else {
          // success: drops egress card cleanly!
          expect(caught).toBeNull();
          expect(useApprovals.getState().egress.some((e) => e.requestId === reqId)).toBe(false);
        }
      } else if (action === 5) {
        // Terminal tabs across projects + output + activeByProject isolation.
        const pid = pick(rng, curPids);
        const tid = `term_${seed}_${++tabSeq}`;
        useTerminals.getState().addTab({
          id: tid,
          projectId: pid,
          cwd: must(liveProjects.get(pid), "terminalProject").root,
          title: pick(rng, ADVERSARIAL_STRINGS),
          exited: false,
        });
        useTerminals.getState().append(tid, `out-${pick(rng, ADVERSARIAL_STRINGS)}\r\n`);
        useTerminals.getState().markInput(tid, "ls\r");
        useTerminals.getState().append(tid, "after-enter");
        expect(useTerminals.getState().activeByProject[pid]).toBe(tid);
      } else if (action === 6) {
        // Processes + scroll + UI state + fuzzy file search on adversarial paths.
        const cid = pick(rng, curCids);
        const pid = must(liveChats.get(cid), "processChat").projectId;
        emitToAll({
          type: "processes_changed",
          chatId: cid,
          processes: [
            {
              pid: 1000 + step,
              toolCallId: `tc_proc_${step}`,
              command: pick(rng, ADVERSARIAL_STRINGS),
              started: "2026-12-13T00:00:00Z",
            },
          ],
        });
        saveScroll(cid, Math.floor(rng() * 5000));
        useUi.getState().setMode(pid, rng() < 0.5 ? "code" : "work");
        useUi.getState().autoOpen(cid, rng() < 0.5 ? "changes" : "tasks");
        useProjects.getState().toggle(pid);
        const paths = ADVERSARIAL_STRINGS.map((s, idx) => `dir_${idx}/${s}`);
        useProjects.getState().setTree(pid, paths);
        const matches = fuzzyFilter(paths, "dir");
        expect(Array.isArray(matches)).toBe(true);
      } else if (action === 7) {
        // Rapid project add / locate / duplicate-ID update.
        const isLocate = rng() < 0.5;
        if (isLocate) {
          const targetPid = pick(rng, curPids);
          const existing = must(liveProjects.get(targetPid), "locateProject");
          const updated: ProjectMeta = {
            ...existing,
            missing: false,
            root: `/relocated/${seed}/${step}/${pick(rng, ADVERSARIAL_STRINGS).slice(0, 10)}`,
          };
          liveProjects.set(targetPid, updated);
          // Inject duplicate ID alongside updated entry to stress deduplication!
          useProjects.getState().setProjects([...liveProjects.values(), updated]);
        } else {
          const newPid = `p_${seed}_dyn_${step}`;
          const np = makeProject(newPid, pick(rng, ADVERSARIAL_STRINGS), `/ws/${newPid}`);
          liveProjects.set(newPid, np);
          useProjects.getState().setProjects([...liveProjects.values()]);
        }
        useMarketing.getState().ensureInitialized(useProjects.getState().projects.slice(0, 6));
      } else if (action === 8 && curPids.length > 2) {
        // Delete a project (and all its chats) + cascade pruneAllProjects + pruneAllChats!
        const victimPid = must(curPids[curPids.length - 1], "victimPid");
        // Keep raceChatId's project alive until final verification if needed, or let it prune too.
        liveProjects.delete(victimPid);
        for (const [cid, chat] of [...liveChats.entries()]) {
          if (chat.projectId === victimPid) {
            liveChats.delete(cid);
            draftOracle.delete(cid);
          }
        }
        for (const [k, v] of [...preservedMarketingOracle.entries()]) {
          if (v.projectId === victimPid) preservedMarketingOracle.delete(k);
        }
        pruneAllProjects(liveProjects.keys());
        pruneAllChats(liveChats.keys());
        useMarketing.getState().ensureInitialized(useProjects.getState().projects.slice(0, 6));
      } else if (action === 9 && curCids.length > 2) {
        // Delete a single chat + pruneAllChats!
        const victimCid = must(curCids[curCids.length - 1], "victimCid");
        liveChats.delete(victimCid);
        draftOracle.delete(victimCid);
        pruneAllChats(liveChats.keys());
      } else if (action === 10) {
        // Out-of-order tool updates, duplicate tool IDs, change merge cancellation, and 3-level deep ancestor cycle attack!
        const cid = pick(rng, curCids);
        const rootId = `deep_${seed}_${++toolSeq}`;
        const midId = `deep_${seed}_${++toolSeq}`;
        const leafId = `deep_${seed}_${++toolSeq}`;
        // Update for non-existent tool must be a safe no-op.
        useEvents.getState().updateTool(cid, "nonexistent_tool", { status: "failed" });
        // Build 3-level chain root -> mid -> leaf.
        useEvents.getState().addToolCall(cid, makeToolCall(rootId, "main", undefined, "root"));
        // Duplicate addToolCall must be ignored.
        useEvents.getState().addToolCall(cid, makeToolCall(rootId, "main", undefined, "dup"));
        useEvents
          .getState()
          .updateTool(cid, rootId, { status: "in_progress", subagentSessionId: `s_${rootId}` });
        useEvents.getState().addToolCall(cid, makeToolCall(midId, `s_${rootId}`, undefined, "mid"));
        useEvents
          .getState()
          .updateTool(cid, midId, { status: "in_progress", subagentSessionId: `s_${midId}` });
        useEvents
          .getState()
          .addToolCall(cid, makeToolCall(leafId, `s_${midId}`, undefined, "leaf"));
        // Deep 2-hop ancestor cycle attack: leaf tries to claim root's session AND mid's session!
        useEvents
          .getState()
          .updateTool(cid, leafId, { status: "in_progress", subagentSessionId: "main" });
        useEvents
          .getState()
          .updateTool(cid, leafId, { status: "in_progress", subagentSessionId: `s_${rootId}` });
        assertAcyclicEventLog(seed, cid, must(useEvents.getState().logs[cid], "deepLog"));

        // File change merge: added + modified -> added; added + deleted -> removed; directory trailing `/` ignored.
        const p = `tmp_${seed}_${step}.ts`;
        useEvents.getState().addChanges(cid, [
          { path: "ignored_dir/", kind: "added" },
          { path: p, kind: "added" },
          { path: p, kind: "modified" },
          { path: p, kind: "deleted" },
        ]);
        const changes = useEvents.getState().logs[cid]?.changes ?? [];
        expect(changes.some((c) => c.path === p || c.path === "ignored_dir/")).toBe(false);
      }
    }

    // Final prune + strict invariant check across EVERY store!
    const finalProjectIds = new Set(liveProjects.keys());
    const finalChatIds = new Set(liveChats.keys());
    pruneAllProjects(finalProjectIds);
    pruneAllChats(finalChatIds);

    assertZeroOrphans(seed, finalProjectIds, finalChatIds);

    // Verify ZERO cross-chat draft leaks: every surviving chat matches draftOracle.
    const actualDrafts = useUi.getState().drafts;
    for (const [cid, expectedDraft] of draftOracle.entries()) {
      expect(actualDrafts[cid]).toBe(expectedDraft);
    }

    // Verify ZERO lost preserved marketing drafts on surviving projects (and custom folders).
    const mktAfter = useMarketing.getState();
    const mktProjectIds = new Set(mktAfter.projects.map((p) => p.id));
    if (customFolderId) {
      expect(mktProjectIds.has(customFolderId)).toBe(true);
    }
    for (const [key, expected] of preservedMarketingOracle.entries()) {
      if (!mktProjectIds.has(expected.projectId)) continue;
      const kept = mktAfter.preserved[key];
      if (!kept) {
        throw new Error(`seed ${seed}: lost preserved marketing draft ${key}`);
      }
      expect(kept.hook).toBe(expected.hook);
      expect(kept.body).toBe(expected.body);
      expect(kept.status).toBe(expected.status);
    }

    off2();
    offRestore();
  } finally {
    setItemSpy.mockRestore();
  }
}

describe("500-Seed Desktop Chaos & Vibe-Hardening Fuzzer (AB-301 + AB-302 + AB-303)", () => {
  beforeEach(() => {
    resetStores();
    invokeMock.mockReset();
    listenMock.mockReset();
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  it("passes 500 distinct deterministic Mulberry32 chaos seeds with zero invariant violations", async () => {
    const TOTAL_SEEDS = 500;
    for (let seed = 1; seed <= TOTAL_SEEDS; seed++) {
      await runChaosSeed(seed);
    }
  }, 60_000);

  it("hardens live React UI against XSS/SQLi/path-traversal payloads and rapid chat-switch races mid-send, mid-rename, mid-compact, and mid-egress-cancel", async () => {
    const xssTitle = `<script>window.__pwned=1</script><img src=x onerror="window.__pwned=2">`;
    const sqliName = `' OR '1'='1'; DROP TABLE projects;-- ${"Z".repeat(52)}`;
    const traversalRoot = "/workspace/../../etc/passwd";

    const pA = makeProject("proj_a", sqliName, traversalRoot);
    const pB = makeProject("proj_b", "🚀🔥日本語プロジェクト", "/workspace/beta");
    const cA = makeChat("chat_a", "proj_a", xssTitle, 1);
    const cB = makeChat("chat_b", "proj_b", "Beta Chat", 2);

    const tl: Timeline = {
      description: "Chaos UI isolation timeline",
      projects: [pA, pB],
      chats: [cA, cB],
      activeChatId: "chat_a",
      trees: { proj_a: ["src/a.ts"], proj_b: ["src/b.ts"] },
      files: {},
      snapshots: {},
      steps: [],
    };
    const client = fixtureClient(tl, { speed: 0 });

    const sendA = deferredVoid();
    const rename1 = deferredVoid();
    const rename2 = deferredVoid();
    const compactA = deferredVoid();
    let renameCallCount = 0;

    vi.spyOn(client, "sendPrompt").mockImplementation((cid) => {
      if (cid === "chat_a") return sendA.promise;
      return Promise.resolve();
    });
    vi.spyOn(client, "renameChat").mockImplementation(() => {
      renameCallCount += 1;
      return renameCallCount === 1 ? rename1.promise : rename2.promise;
    });
    vi.spyOn(client, "compactChat").mockImplementation((cid) => {
      if (cid === "chat_a") return compactA.promise;
      return Promise.resolve();
    });

    const { container } = render(<Main client={client} />);
    await waitFor(() => expect(screen.getByLabelText("Message")).toBeInTheDocument());

    // 1. XSS safety: script tag must never execute or appear as a live <script> DOM node.
    expect(container.querySelectorAll("script")).toHaveLength(0);
    expect((window as unknown as Record<string, unknown>).__pwned).toBeUndefined();

    // 2. Rapid chat switching mid-send: send in Chat A, switch to Chat B, type in Chat B, fail Chat A.
    const box = screen.getByLabelText("Message") as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "Draft A with ../../etc/passwd" } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    expect(box).toBeDisabled();

    // Switch to Chat B while Chat A send is still in flight!
    fireEvent.click(screen.getByRole("button", { name: /Beta Chat/ }));
    await waitFor(() => expect(useChats.getState().selectedChatId).toBe("chat_b"));
    const boxB = screen.getByLabelText("Message") as HTMLTextAreaElement;
    expect(boxB).not.toBeDisabled();
    expect(boxB.value).toBe("");
    fireEvent.change(boxB, { target: { value: "Draft B safe" } });

    // Chat A send fails -> Chat A draft preserved, Chat B draft untouched, NO error leaked onto Chat B!
    await act(async () => {
      sendA.reject(new CoreError("send_failed", "Network offline"));
      await Promise.resolve();
    });
    expect(useUi.getState().drafts["chat_a"]).toBe("Draft A with ../../etc/passwd");
    expect(useUi.getState().drafts["chat_b"]).toBe("Draft B safe");
    expect(screen.queryByRole("alert")).toBeNull();

    // Switch back to Chat A -> its error and preserved draft are still there.
    fireEvent.click(screen.getByRole("button", { name: new RegExp(xssTitle.slice(0, 10)) }));
    await waitFor(() => expect(useChats.getState().selectedChatId).toBe("chat_a"));
    expect(screen.getByRole("alert")).toHaveTextContent("Network offline");
    expect((screen.getByLabelText("Message") as HTMLTextAreaElement).value).toBe(
      "Draft A with ../../etc/passwd",
    );

    // 3. Rapid out-of-order rename race: rename #1 resolves AFTER rename #2 -> rename #2 must win!
    const titleBtn = screen.getByTitle("Rename chat");
    fireEvent.click(titleBtn);
    const titleInput = screen.getByLabelText("Chat title");
    fireEvent.change(titleInput, { target: { value: "Stale Title 1" } });
    fireEvent.keyDown(titleInput, { key: "Enter" });

    fireEvent.click(screen.getByTitle("Rename chat"));
    const titleInput2 = screen.getByLabelText("Chat title");
    fireEvent.change(titleInput2, { target: { value: "Winner Title 2" } });
    fireEvent.keyDown(titleInput2, { key: "Enter" });

    await act(async () => {
      rename2.resolve();
      await Promise.resolve();
    });
    expect(useChats.getState().chats["chat_a"]?.title).toBe("Winner Title 2");

    await act(async () => {
      rename1.resolve();
      await Promise.resolve();
    });
    // Stale rename #1 must NOT clobber rename #2!
    expect(useChats.getState().chats["chat_a"]?.title).toBe("Winner Title 2");

    // 4. Rapid chat switching mid-compact: start compact on Chat A, switch to Chat B, fail Chat A.
    useChats.getState().setUsage("chat_a", { used: 5000, size: 100000 });
    useChats.getState().setUsage("chat_b", { used: 5000, size: 100000 });
    await waitFor(() => expect(screen.getByRole("button", { name: /Compact/ })).not.toBeDisabled());
    fireEvent.click(screen.getByRole("button", { name: /Compact/ }));

    fireEvent.click(screen.getByRole("button", { name: /Beta Chat/ }));
    await waitFor(() => expect(useChats.getState().selectedChatId).toBe("chat_b"));
    expect(screen.getByRole("button", { name: /Compact/ })).not.toBeDisabled();

    await act(async () => {
      compactA.reject(new CoreError("compact_failed", "Compaction failed on A"));
      await Promise.resolve();
    });
    // Chat B must NOT show Chat A's compact error!
    expect(screen.queryByText("Compaction failed on A")).toBeNull();
  });

  it("handles EgressPrompt cancelled vs hard error and EscalationCard adversarial reply under input lock", async () => {
    vi.useFakeTimers();

    // 1. EgressPrompt: cancelled keeps card open with NO error; hard error shows role="alert".
    const drop = vi.fn();
    const cancelClient = {
      answerEgress: vi.fn().mockRejectedValueOnce(new CoreError("cancelled", "User cancelled")),
    };
    const errClient = {
      answerEgress: vi.fn().mockRejectedValueOnce(new CoreError("egress_err", "Firewall refused")),
    };

    const egView = render(
      <EgressPrompt
        requestId="eg_1"
        host="evil.example.com"
        port={443}
        command="curl https://evil.example.com"
        onAnswer={(a) => submitEgressAnswer(cancelClient as never, "eg_1", a, drop)}
      />,
    );
    await act(async () => {
      vi.advanceTimersByTime(INPUT_LOCK_MS + 50);
    });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Allow once" }));
      await Promise.resolve();
    });
    expect(drop).not.toHaveBeenCalled();
    expect(screen.queryByRole("alert")).toBeNull();

    egView.rerender(
      <EgressPrompt
        requestId="eg_1"
        host="evil.example.com"
        port={443}
        command="curl https://evil.example.com"
        onAnswer={(a) => submitEgressAnswer(errClient as never, "eg_1", a, drop)}
      />,
    );
    await act(async () => {
      vi.advanceTimersByTime(INPUT_LOCK_MS + 50);
    });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Allow once" }));
      await Promise.resolve();
    });
    expect(drop).not.toHaveBeenCalled();
    expect(screen.getByRole("alert")).toHaveTextContent("Firewall refused");
    egView.unmount();

    // 2. EscalationCard: adversarial XSS/traversal reply text + in-flight lock + error alert.
    const pendingEsc = deferredVoid();
    const onEsc = vi.fn().mockReturnValueOnce(pendingEsc.promise);
    const esc = makeEscalation("esc_adv", "<script>alert(1)</script>");
    const { container } = render(<EscalationCard escalation={esc} onAnswer={onEsc} />);
    expect(container.querySelectorAll("script")).toHaveLength(0);

    await act(async () => {
      vi.advanceTimersByTime(INPUT_LOCK_MS + 50);
    });
    fireEvent.click(screen.getByRole("button", { name: "Reply" }));
    const replyArea = screen.getByLabelText("Your instruction");
    const payload = `../../etc/passwd <img src=x onerror=alert(1)> 🚀`;
    fireEvent.change(replyArea, { target: { value: payload } });
    fireEvent.click(screen.getByRole("button", { name: /Send to the lead/ }));
    expect(replyArea).toBeDisabled();
    expect(onEsc).toHaveBeenCalledWith("reply", payload);

    await act(async () => {
      pendingEsc.reject(new CoreError("escalation_busy", "Turn active"));
      await Promise.resolve();
    });
    expect(screen.getByRole("alert")).toHaveTextContent("Turn active");
    expect(replyArea).not.toBeDisabled();

    // 3. ChatHeader: isolated renameError vs compactError display.
    cleanup();
    const hdr = render(
      <ChatHeader
        chat={makeChat("c_hdr", "p_1", "Header Chat", 1)}
        projectName="Proj 1"
        usage={{ used: 100, size: 1000 }}
        running={false}
        panelOpen={false}
        onRename={() => {}}
        renameError="Rename refused"
        onCompact={() => Promise.reject(new Error("Compact refused"))}
        onTogglePanel={() => {}}
      />,
    );
    expect(hdr.getByText("Rename refused")).toBeInTheDocument();
    await act(async () => {
      fireEvent.click(hdr.getByRole("button", { name: /Compact/ }));
      await Promise.resolve();
    });
    expect(hdr.getByText("Compact refused")).toBeInTheDocument();
  });

  it("prunes removed project terminals, output, lastRun, activeByProject, active, and project trees/collapsed completely", () => {
    const p1 = makeProject("p_keep", "Keep", "/ws/keep");
    const p2 = makeProject("p_drop", "Drop", "/ws/drop");
    useProjects.getState().setProjects([p1, p2]);
    useProjects.getState().setTree("p_keep", ["a.ts"]);
    useProjects.getState().setTree("p_drop", ["b.ts"]);
    useProjects.getState().toggle("p_keep");
    useProjects.getState().toggle("p_drop");

    const term = useTerminals.getState();
    term.addTab({
      id: "t_keep",
      projectId: "p_keep",
      cwd: "/ws/keep",
      title: "Keep",
      exited: false,
    });
    term.append("t_keep", "keep-out");
    term.addTab({
      id: "t_drop",
      projectId: "p_drop",
      cwd: "/ws/drop",
      title: "Drop",
      exited: false,
    });
    term.append("t_drop", "drop-out");
    term.setMaximized(true);

    // Active tab currently belongs to p_drop.
    expect(useTerminals.getState().active).toBe("t_drop");

    // Prune p_drop -> t_drop removed from tabs/output/lastRun, p_drop removed from activeByProject/trees/collapsed, active switches to t_keep.
    pruneAllProjects(["p_keep"]);
    const afterKeep = useTerminals.getState();
    expect(afterKeep.tabs.map((t) => t.id)).toEqual(["t_keep"]);
    expect(afterKeep.active).toBe("t_keep");
    expect(afterKeep.activeByProject).toEqual({ p_keep: "t_keep" });
    expect(Object.keys(afterKeep.output)).toEqual(["t_keep"]);
    expect(Object.keys(afterKeep.lastRun)).toEqual(["t_keep"]);
    expect(Object.keys(useProjects.getState().trees)).toEqual(["p_keep"]);
    expect(Object.keys(useProjects.getState().collapsed)).toEqual(["p_keep"]);

    // Prune all projects -> active becomes null, open & maximized reset to false, all maps empty.
    pruneAllProjects([]);
    const afterEmpty = useTerminals.getState();
    expect(afterEmpty.tabs).toEqual([]);
    expect(afterEmpty.active).toBeNull();
    expect(afterEmpty.activeByProject).toEqual({});
    expect(afterEmpty.output).toEqual({});
    expect(afterEmpty.lastRun).toEqual({});
    expect(afterEmpty.open).toBe(false);
    expect(afterEmpty.maximized).toBe(false);
    expect(useProjects.getState().trees).toEqual({});
    expect(useProjects.getState().collapsed).toEqual({});
  });
});
