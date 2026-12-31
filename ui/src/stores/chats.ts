import { create } from "zustand";
import { clock } from "./clock";
import type { ChatMeta, HarnessState, StopReason } from "../core/types.gen";

export interface Usage {
  used: number;
  size: number;
}

interface ChatsState {
  chats: Record<string, ChatMeta>;
  selectedChatId: string | null;
  running: Record<string, boolean>;
  usage: Record<string, Usage>;
  lastStop: Record<string, StopReason>;
  /** Clock time of the last event per chat, for the stalled check. */
  lastEvent: Record<string, number>;
  /** Clock time the current or last turn started, per chat. */
  turnStartedAt: Record<string, number>;
  harness: { state: HarnessState; detail: string } | null;
  setChats(chats: ChatMeta[]): void;
  upsert(chat: ChatMeta): void;
  select(chatId: string | null): void;
  setRunning(chatId: string, running: boolean, stop?: StopReason): void;
  setUsage(chatId: string, usage: Usage): void;
  setHarness(state: HarnessState, detail: string): void;
  touch(chatId: string, at: number): void;
  pruneChats(keepIds: Iterable<string>): void;
}

function pickKeys<T>(record: Record<string, T>, keep: ReadonlySet<string>): Record<string, T> {
  const out: Record<string, T> = {};
  for (const [k, v] of Object.entries(record)) {
    if (keep.has(k)) out[k] = v;
  }
  return out;
}

export const useChats = create<ChatsState>()((set) => ({
  chats: {},
  selectedChatId: null,
  running: {},
  usage: {},
  lastStop: {},
  lastEvent: {},
  turnStartedAt: {},
  harness: null,
  setChats: (list) =>
    set((s) => {
      const chats = Object.fromEntries(list.map((c) => [c.id, c]));
      const keep = new Set(Object.keys(chats));
      return {
        chats,
        selectedChatId: s.selectedChatId && keep.has(s.selectedChatId) ? s.selectedChatId : null,
        running: pickKeys(s.running, keep),
        usage: pickKeys(s.usage, keep),
        lastStop: pickKeys(s.lastStop, keep),
        lastEvent: pickKeys(s.lastEvent, keep),
        turnStartedAt: pickKeys(s.turnStartedAt, keep),
      };
    }),
  upsert: (chat) => set((s) => ({ chats: { ...s.chats, [chat.id]: chat } })),
  select: (selectedChatId) => set({ selectedChatId }),
  setRunning: (chatId, running, stop) =>
    set((s) => ({
      running: { ...s.running, [chatId]: running },
      turnStartedAt:
        running && !s.running[chatId] ? { ...s.turnStartedAt, [chatId]: clock() } : s.turnStartedAt,
      lastStop: stop ? { ...s.lastStop, [chatId]: stop } : s.lastStop,
      harness:
        running && (s.harness === null || s.harness.state === "starting")
          ? { state: "ready", detail: s.harness?.detail ?? "" }
          : s.harness,
    })),
  setUsage: (chatId, usage) => set((s) => ({ usage: { ...s.usage, [chatId]: usage } })),
  setHarness: (state, detail) =>
    set((s) => {
      if (state !== "failed") {
        return { harness: { state, detail } };
      }
      // When the harness stops/fails, no chat can remain in a "working" state.
      const nextRunning: Record<string, boolean> = {};
      const nextLastStop: Record<string, StopReason> = { ...s.lastStop };
      for (const [id, active] of Object.entries(s.running)) {
        nextRunning[id] = false;
        if (active) nextLastStop[id] = "interrupted";
      }
      return {
        harness: { state, detail },
        running: nextRunning,
        lastStop: nextLastStop,
      };
    }),
  touch: (chatId, at) => set((s) => ({ lastEvent: { ...s.lastEvent, [chatId]: at } })),
  pruneChats: (keepIds) =>
    set((s) => {
      const keep = new Set(keepIds);
      return {
        chats: pickKeys(s.chats, keep),
        selectedChatId: s.selectedChatId && keep.has(s.selectedChatId) ? s.selectedChatId : null,
        running: pickKeys(s.running, keep),
        usage: pickKeys(s.usage, keep),
        lastStop: pickKeys(s.lastStop, keep),
        lastEvent: pickKeys(s.lastEvent, keep),
        turnStartedAt: pickKeys(s.turnStartedAt, keep),
      };
    }),
}));

/** Pre-indexes all chats by `projectId` in O(C), sorting each project's bucket newest first. */
export function indexChatsByProject(chats: Record<string, ChatMeta>): Map<string, ChatMeta[]> {
  const byProject = new Map<string, ChatMeta[]>();
  for (const chat of Object.values(chats)) {
    let bucket = byProject.get(chat.projectId);
    if (!bucket) {
      bucket = [];
      byProject.set(chat.projectId, bucket);
    }
    bucket.push(chat);
  }
  for (const bucket of byProject.values()) {
    bucket.sort((a, b) => b.updated.localeCompare(a.updated));
  }
  return byProject;
}

/** Chats of a project, newest first. */
export function chatsOf(chats: Record<string, ChatMeta>, projectId: string): ChatMeta[] {
  return Object.values(chats)
    .filter((c) => c.projectId === projectId)
    .sort((a, b) => b.updated.localeCompare(a.updated));
}

/**
 * Single source of truth for whether a chat is actively working.
 * Never reports a chat as working when the harness is failed/stopped.
 */
export function isChatWorking(
  state: Pick<ChatsState, "running" | "harness">,
  chatId: string | null | undefined,
): boolean {
  if (!chatId) return false;
  if (state.harness?.state === "failed") return false;
  return Boolean(state.running[chatId]);
}

/**
 * Single source of truth for whether a chat is an empty draft.
 * Unloaded chats (log === undefined) are only treated as empty if they still have
 * the default "New chat" title, created === updated, and are not imported.
 */
export function isEmptyDraftChat(
  chat: ChatMeta,
  log: { items: readonly unknown[] } | undefined,
  running: boolean,
): boolean {
  if (running || chat.running) return false;
  if (log !== undefined) return log.items.length === 0;
  return !chat.imported && chat.title === "New chat" && chat.created === chat.updated;
}

/**
 * Single source of truth for the footer connection chip state.
 * Keeps footer status consistent with active turn state.
 */
export function effectiveHarnessState(
  state: Pick<ChatsState, "running" | "harness">,
): HarnessState {
  if (state.harness) return state.harness.state;
  if (Object.values(state.running).some(Boolean)) return "ready";
  return "starting";
}
