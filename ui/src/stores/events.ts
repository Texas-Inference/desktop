import { create } from "zustand";
import { clock } from "./clock";
import type {
  ChangeKind,
  ChangedPath,
  Location,
  StopReason,
  Task,
  ToolCall,
  ToolResult,
  ToolStatus,
} from "../core/types.gen";

/** Live output kept per command card (spec 9.2: cap 1 MB per call). */
export const OUTPUT_CAP = 1024 * 1024;

export type ChatItem =
  | { kind: "user"; id: string; text: string }
  | {
      kind: "assistant";
      id: string;
      text: string;
      streaming: boolean;
      startedAt?: number;
      thoughtDurationMs?: number;
      tokensPerSec?: number;
    }
  | {
      kind: "thought";
      id: string;
      text: string;
      streaming: boolean;
      startedAt?: number;
      durationMs?: number;
    }
  | { kind: "tool"; id: string }
  | { kind: "turn_end"; id: string; stopReason: StopReason }
  | { kind: "compacted"; id: string; before: number; after: number }
  | { kind: "error"; id: string; code: string; message: string };

export interface ToolState {
  call: ToolCall;
  status: ToolStatus;
  output: string;
  outputTruncated: boolean;
  result?: ToolResult;
  locations?: Location[];
  subagentSessionId?: string;
  pid?: number;
  /** Child tool call ids, for a subagent card. */
  children: string[];
  /** Clock times the call was announced and finished. */
  startedAt: number;
  endedAt?: number;
  /** Event order: when the call was announced and when it finished (clock times can tie). */
  seq: number;
  endSeq?: number;
}

export interface ChatLog {
  items: ChatItem[];
  tools: Record<string, ToolState>;
  /** Subagent session id to its `delegate` tool call id. */
  subagents: Record<string, string>;
  tasks: Task[];
  /** Files changed in this chat, in first-change order. */
  changes: ChangedPath[];
}

export const emptyLog = (): ChatLog => ({
  items: [],
  tools: {},
  subagents: {},
  tasks: [],
  changes: [],
});

/** Shared empty log sentinel so selectors never allocate a fresh object per render. */
export const EMPTY_LOG: ChatLog = Object.freeze({
  items: [],
  tools: {},
  subagents: {},
  tasks: [],
  changes: [],
}) as ChatLog;

export interface ToolUpdate {
  status: ToolStatus;
  liveChunk?: { text: string };
  result?: ToolResult;
  locations?: Location[];
  subagentSessionId?: string;
  pid?: number;
}

interface EventsState {
  logs: Record<string, ChatLog>;
  addUser(chatId: string, id: string, text: string): void;
  appendText(chatId: string, kind: "assistant" | "thought", id: string, text: string): void;
  finishAssistant(chatId: string, id: string, text: string): void;
  addToolCall(chatId: string, call: ToolCall): void;
  updateTool(chatId: string, toolCallId: string, update: ToolUpdate): void;
  setTasks(chatId: string, tasks: Task[]): void;
  addChanges(chatId: string, paths: ChangedPath[]): void;
  endTurn(chatId: string, stopReason: StopReason): void;
  addCompacted(chatId: string, before: number, after: number): void;
  addError(chatId: string, code: string, message: string): void;
  pruneChats(keepIds: Iterable<string>): void;
}

let seq = 0;
const nextId = (prefix: string) => `${prefix}-${++seq}`;
let order = 0;

/** Standard ~4 chars/token estimate for streamed assistant output when exact token counts are absent. */
function estimateResponseTokens(text: string): number {
  const trimmed = text.trim();
  if (!trimmed) return 0;
  return Math.max(1, Math.round(trimmed.length / 4));
}

function computeTokensPerSec(
  text: string,
  startedAt: number | undefined,
  now: number,
): number | undefined {
  if (startedAt === undefined || !Number.isFinite(startedAt)) return undefined;
  const elapsedMs = now - startedAt;
  if (!Number.isFinite(elapsedMs) || elapsedMs < 50) return undefined;
  const tokens = estimateResponseTokens(text);
  if (tokens <= 0) return undefined;
  const tps = tokens / (elapsedMs / 1000);
  if (!Number.isFinite(tps) || tps <= 0) return undefined;
  return tps >= 10 ? Math.round(tps) : Math.round(tps * 10) / 10;
}

/** Sums thinking duration (ms) of thought blocks immediately preceding an assistant reply. */
function precedingThoughtDurationMs(items: ChatItem[]): number | undefined {
  let total = 0;
  for (let i = items.length - 1; i >= 0; i--) {
    const it = items[i];
    if (!it) continue;
    if (it.kind === "thought") {
      if (it.durationMs !== undefined && Number.isFinite(it.durationMs) && it.durationMs > 0) {
        total += it.durationMs;
      }
      continue;
    }
    if (it.kind === "user" || it.kind === "assistant" || it.kind === "turn_end") {
      break;
    }
  }
  return total > 0 ? total : undefined;
}

/** Ends streaming on every open text item, finalizing duration and decode speed. */
function closeStreams(items: ChatItem[]): ChatItem[] {
  let hasStreaming = false;
  for (let i = items.length - 1; i >= 0; i--) {
    const it = items[i];
    if (it && (it.kind === "assistant" || it.kind === "thought") && it.streaming) {
      hasStreaming = true;
      break;
    }
  }
  if (!hasStreaming) return items;
  const now = clock();
  return items.map((it) => {
    if (it.kind === "thought" && it.streaming) {
      const durationMs =
        it.startedAt !== undefined ? Math.max(0, now - it.startedAt) : it.durationMs;
      return { ...it, streaming: false, durationMs };
    }
    if (it.kind === "assistant" && it.streaming) {
      const tokensPerSec = it.tokensPerSec ?? computeTokensPerSec(it.text, it.startedAt, now);
      return { ...it, streaming: false, tokensPerSec };
    }
    return it;
  });
}

function mergeChange(prev: ChangeKind | undefined, next: ChangeKind): ChangeKind | null {
  if (prev === "added" && next === "modified") return "added";
  if (prev === "added" && next === "deleted") return null;
  return next;
}

export const useEvents = create<EventsState>()((set) => {
  const edit = (chatId: string, fn: (log: ChatLog) => ChatLog) =>
    set((s) => ({ logs: { ...s.logs, [chatId]: fn(s.logs[chatId] ?? emptyLog()) } }));

  return {
    logs: {},
    addUser: (chatId, id, text) =>
      edit(chatId, (log) => ({
        ...log,
        items: [...closeStreams(log.items), { kind: "user", id, text }],
      })),
    appendText: (chatId, kind, id, text) =>
      edit(chatId, (log) => {
        const len = log.items.length;
        // O(1) fast path: streaming tokens almost always append to the tail item.
        if (len > 0) {
          const tail = log.items[len - 1];
          if (tail && tail.kind === kind && tail.id === id) {
            const items = log.items.slice();
            items[len - 1] = { ...tail, text: tail.text + text, streaming: true };
            return { ...log, items };
          }
        }
        // Fallback reverse scan for out-of-order / interleaved delta updates.
        for (let i = len - 2; i >= 0; i--) {
          const it = log.items[i];
          if (it && it.kind === kind && it.id === id) {
            const items = log.items.slice();
            items[i] = { ...it, text: it.text + text, streaming: true };
            return { ...log, items };
          }
        }
        const closed = closeStreams(log.items);
        const now = clock();
        const nextItem: ChatItem =
          kind === "assistant"
            ? {
                kind: "assistant",
                id,
                text,
                streaming: true,
                startedAt: now,
                thoughtDurationMs: precedingThoughtDurationMs(closed),
              }
            : {
                kind: "thought",
                id,
                text,
                streaming: true,
                startedAt: now,
              };
        return {
          ...log,
          items: [...closed, nextItem],
        };
      }),
    finishAssistant: (chatId, id, text) =>
      edit(chatId, (log) => {
        const now = clock();
        for (let i = log.items.length - 1; i >= 0; i--) {
          const it = log.items[i];
          if (it && it.kind === "assistant" && it.id === id) {
            const items = log.items.slice();
            const thoughtDurationMs =
              it.thoughtDurationMs ?? precedingThoughtDurationMs(log.items.slice(0, i));
            const tokensPerSec = it.tokensPerSec ?? computeTokensPerSec(text, it.startedAt, now);
            items[i] = {
              kind: "assistant",
              id,
              text,
              streaming: false,
              startedAt: it.startedAt,
              thoughtDurationMs,
              tokensPerSec,
            };
            return { ...log, items };
          }
        }
        const closed = closeStreams(log.items);
        const done: ChatItem = {
          kind: "assistant",
          id,
          text,
          streaming: false,
          thoughtDurationMs: precedingThoughtDurationMs(closed),
        };
        return { ...log, items: [...closed, done] };
      }),
    addToolCall: (chatId, call) =>
      edit(chatId, (log) => {
        if (log.tools[call.id]) return log;
        const state: ToolState = {
          call,
          status: "pending",
          output: "",
          outputTruncated: false,
          children: [],
          startedAt: clock(),
          seq: ++order,
        };
        const tools = { ...log.tools, [call.id]: state };
        const parentId =
          (call.parentId && log.tools[call.parentId] ? call.parentId : undefined) ??
          log.subagents[call.sessionId];
        const parent = parentId ? tools[parentId] : undefined;
        if (parentId && parent) {
          tools[call.id] = { ...state, call: { ...call, parentId } };
          tools[parentId] = { ...parent, children: [...parent.children, call.id] };
          return { ...log, tools };
        }
        return {
          ...log,
          tools,
          items: [...closeStreams(log.items), { kind: "tool", id: call.id }],
        };
      }),
    updateTool: (chatId, toolCallId, u) =>
      edit(chatId, (log) => {
        const prev = log.tools[toolCallId];
        if (!prev) return log;
        let output = prev.output;
        let outputTruncated = prev.outputTruncated;
        if (u.liveChunk && !outputTruncated) {
          output += u.liveChunk.text;
          if (output.length > OUTPUT_CAP) {
            output = output.slice(0, OUTPUT_CAP);
            outputTruncated = true;
          }
        }
        const next: ToolState = {
          ...prev,
          status: u.status,
          output,
          outputTruncated,
          result: u.result ?? prev.result,
          locations: u.locations ?? prev.locations,
          subagentSessionId: u.subagentSessionId ?? prev.subagentSessionId,
          pid: u.pid ?? prev.pid,
          endedAt:
            u.status === "completed" || u.status === "failed"
              ? (prev.endedAt ?? clock())
              : undefined,
          endSeq:
            u.status === "completed" || u.status === "failed"
              ? (prev.endSeq ?? ++order)
              : undefined,
        };
        const subagents = u.subagentSessionId
          ? { ...log.subagents, [u.subagentSessionId]: toolCallId }
          : log.subagents;
        const tools: Record<string, ToolState> = { ...log.tools, [toolCallId]: next };
        let items = log.items;
        if (u.subagentSessionId) {
          const owned = new Set<string>();
          const parentOf = new Map<string, string>();
          for (const t of Object.values(tools)) {
            for (const c of t.children) {
              owned.add(c);
              parentOf.set(c, t.call.id);
            }
          }
          const ancestors = new Set<string>([toolCallId]);
          let cur: string | undefined = parentOf.get(toolCallId) ?? next.call.parentId;
          while (cur && !ancestors.has(cur)) {
            ancestors.add(cur);
            cur = parentOf.get(cur) ?? tools[cur]?.call.parentId;
          }
          const orphans = Object.values(tools)
            .filter(
              (t) =>
                !ancestors.has(t.call.id) &&
                t.call.sessionId === u.subagentSessionId &&
                !owned.has(t.call.id),
            )
            .sort((a, b) => a.seq - b.seq);
          if (orphans.length > 0) {
            const reparented = new Set(orphans.map((o) => o.call.id));
            const mergedChildren = [...next.children, ...orphans.map((o) => o.call.id)].sort(
              (a, b) => (tools[a]?.seq ?? 0) - (tools[b]?.seq ?? 0),
            );
            tools[toolCallId] = { ...next, children: mergedChildren };
            for (const orphan of orphans) {
              tools[orphan.call.id] = {
                ...orphan,
                call: { ...orphan.call, parentId: toolCallId },
              };
            }
            items = log.items.filter((it) => !(it.kind === "tool" && reparented.has(it.id)));
          }
        }
        return { ...log, items, subagents, tools };
      }),
    setTasks: (chatId, tasks) => edit(chatId, (log) => ({ ...log, tasks })),
    addChanges: (chatId, paths) =>
      edit(chatId, (log) => {
        const changes = [...log.changes];
        for (const p of paths) {
          if (p.path.endsWith("/")) continue;
          const idx = changes.findIndex((c) => c.path === p.path);
          const kind = mergeChange(idx >= 0 ? changes[idx]?.kind : undefined, p.kind);
          if (idx >= 0 && kind === null) changes.splice(idx, 1);
          else if (idx >= 0 && kind) changes[idx] = { path: p.path, kind };
          else if (kind) changes.push({ path: p.path, kind });
        }
        return { ...log, changes };
      }),
    endTurn: (chatId, stopReason) =>
      edit(chatId, (log) => ({
        ...log,
        items: [...closeStreams(log.items), { kind: "turn_end", id: nextId("end"), stopReason }],
      })),
    addCompacted: (chatId, before, after) =>
      edit(chatId, (log) => ({
        ...log,
        items: [
          ...closeStreams(log.items),
          { kind: "compacted", id: nextId("cmp"), before, after },
        ],
      })),
    addError: (chatId, code, message) =>
      edit(chatId, (log) => ({
        ...log,
        items: [...closeStreams(log.items), { kind: "error", id: nextId("err"), code, message }],
      })),
    pruneChats: (keepIds) =>
      set((s) => {
        const keep = new Set(keepIds);
        let changed = false;
        const logs: Record<string, ChatLog> = {};
        for (const [id, log] of Object.entries(s.logs)) {
          if (keep.has(id)) logs[id] = log;
          else changed = true;
        }
        return changed ? { logs } : s;
      }),
  };
});
