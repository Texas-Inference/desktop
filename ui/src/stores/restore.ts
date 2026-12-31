import { useChats } from "./chats";
import { useUi, type CenterView, type ChatPane, type DeskTab, type PanelTab } from "./ui";

/**
 * Restore (spec 15 step 7): reopening the app brings back the open chat,
 * the center view, the right panel and its tab, the Work mode pane, and
 * each chat's scroll position. Saved in the webview's local storage, which
 * holds no chat content. Projects and chats come back from the core, and a
 * turn cut off by the quit replays as interrupted (core `mark_open_turn`).
 */
export const RESTORE_KEY = "ti.restore.v1";

/** Debounce window for localStorage persistence so scroll/view bursts coalesce into one write. */
export const RESTORE_DEBOUNCE_MS = 150;

export interface Saved {
  chatId: string | null;
  view: CenterView;
  panelOpen: boolean;
  tab: PanelTab;
  deskTab: DeskTab;
  chatPane: ChatPane;
  /** Pixels from the top, per chat. */
  scroll: Record<string, number>;
}

function storage(): Storage | undefined {
  return globalThis.localStorage ?? undefined;
}

export function loadSaved(): Saved | null {
  try {
    const raw = storage()?.getItem(RESTORE_KEY);
    if (!raw) return null;
    const value = JSON.parse(raw) as Partial<Saved>;
    if (typeof value !== "object" || value === null) return null;
    return {
      chatId: typeof value.chatId === "string" ? value.chatId : null,
      view:
        value.view === "desk" || value.view === "board" || value.view === "eval-lab"
          ? value.view
          : "chat",
      panelOpen: value.panelOpen !== false,
      tab: (value.tab ?? "files") as PanelTab,
      deskTab: (value.deskTab ?? "home") as DeskTab,
      chatPane: value.chatPane === "graph" ? "graph" : "messages",
      scroll: value.scroll && typeof value.scroll === "object" ? value.scroll : {},
    };
  } catch {
    return null;
  }
}

let scroll: Record<string, number> = loadSaved()?.scroll ?? {};
let saveTimer: ReturnType<typeof setTimeout> | null = null;

function writeNow(): void {
  const ui = useUi.getState();
  const saved: Saved = {
    chatId: useChats.getState().selectedChatId,
    view: ui.view,
    panelOpen: ui.panelOpen,
    tab: ui.tab,
    deskTab: ui.deskTab,
    chatPane: ui.chatPane,
    scroll,
  };
  try {
    storage()?.setItem(RESTORE_KEY, JSON.stringify(saved));
  } catch {
    // A full or blocked storage only loses the restore.
  }
}

function scheduleSave(): void {
  if (saveTimer !== null) clearTimeout(saveTimer);
  saveTimer = setTimeout(() => {
    saveTimer = null;
    writeNow();
  }, RESTORE_DEBOUNCE_MS);
}

/** Immediately writes any pending debounced restore state to localStorage. */
export function flushRestore(): void {
  if (saveTimer !== null) {
    clearTimeout(saveTimer);
    saveTimer = null;
    writeNow();
  }
}

/** The saved scroll offset of a chat, if any. */
export function savedScroll(chatId: string): number | undefined {
  return scroll[chatId];
}

/** Returns the current in-memory scroll map keys (for diagnostics and tests). */
export function savedScrollKeys(): string[] {
  return Object.keys(scroll);
}

export function saveScroll(chatId: string, offset: number): void {
  scroll = { ...scroll, [chatId]: Math.max(0, Math.round(offset)) };
  scheduleSave();
}

/** Removes scroll offsets for chats that no longer exist. */
export function pruneScroll(keepIds: Iterable<string>): void {
  const keep = new Set(keepIds);
  let changed = false;
  const next: Record<string, number> = {};
  for (const [id, offset] of Object.entries(scroll)) {
    if (keep.has(id)) next[id] = offset;
    else changed = true;
  }
  if (!changed) return;
  scroll = next;
  scheduleSave();
}

/**
 * Applies the saved view once the core's projects and chats are known,
 * then keeps saving persisted changes (debounced). Returns the unsubscribe function.
 */
export function restoreView(knownChats: string[]): () => void {
  const knownSet = new Set(knownChats);
  const saved = loadSaved();
  if (saved) {
    const prunedScroll: Record<string, number> = {};
    let pruned = false;
    for (const [id, offset] of Object.entries(saved.scroll)) {
      if (knownSet.has(id)) prunedScroll[id] = offset;
      else pruned = true;
    }
    scroll = prunedScroll;
    const ui = useUi.getState();
    if (saved.chatId && knownSet.has(saved.chatId)) {
      useChats.getState().select(saved.chatId);
    }
    ui.setView(saved.view);
    if (saved.panelOpen) ui.openPanel(saved.tab);
    else useUi.setState({ panelOpen: false, tab: saved.tab });
    ui.setDeskTab(saved.deskTab);
    ui.setChatPane(saved.chatPane);
    if (pruned || (saved.chatId !== null && !knownSet.has(saved.chatId))) {
      scheduleSave();
    }
  } else {
    pruneScroll(knownSet);
  }
  const offUi = useUi.subscribe((s, prev) => {
    if (
      s.view !== prev.view ||
      s.panelOpen !== prev.panelOpen ||
      s.tab !== prev.tab ||
      s.deskTab !== prev.deskTab ||
      s.chatPane !== prev.chatPane
    ) {
      scheduleSave();
    }
  });
  const offChats = useChats.subscribe((s, prev) => {
    if (s.selectedChatId !== prev.selectedChatId) scheduleSave();
  });
  const onUnload = () => flushRestore();
  const onVisibility = () => {
    if (document.visibilityState === "hidden") flushRestore();
  };
  if (typeof window !== "undefined") {
    window.addEventListener("beforeunload", onUnload);
    window.addEventListener("pagehide", onUnload);
  }
  if (typeof document !== "undefined") {
    document.addEventListener("visibilitychange", onVisibility);
  }
  return () => {
    offUi();
    offChats();
    if (typeof window !== "undefined") {
      window.removeEventListener("beforeunload", onUnload);
      window.removeEventListener("pagehide", onUnload);
    }
    if (typeof document !== "undefined") {
      document.removeEventListener("visibilitychange", onVisibility);
    }
    flushRestore();
  };
}

/** Tests start from nothing saved. */
export function resetRestore(): void {
  if (saveTimer !== null) {
    clearTimeout(saveTimer);
    saveTimer = null;
  }
  scroll = {};
  storage()?.removeItem(RESTORE_KEY);
}
