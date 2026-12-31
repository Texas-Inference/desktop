import { create } from "zustand";
import { loadChromeMcpConfig, saveChromeMcpConfig } from "../lib/chromeMcp";

export type PanelTab = "files" | "changes" | "tasks" | "agents" | "brain" | "team";

export const CORE_PANEL_TABS: readonly PanelTab[] = ["files", "changes", "tasks", "agents"];
export const EXTRA_PANEL_TABS: readonly PanelTab[] = ["brain", "team"];
export const PANEL_TABS_STORAGE_KEY = "ti.panelTabs.v1";

/** The Code mode right column (founder, round 3): Changes by default, then Files, Agents, Graph. */
export type DockTab = "changes" | "files" | "agents" | "graph";

/** The center region: one chat, the Executive Desk (spec 10.5), Live Board & Team Ops, or Eval Lab. */
export type CenterView = "chat" | "desk" | "board" | "eval-lab";

/** The Executive Desk tabs. */
export type DeskTab = "home" | "morning" | "today" | "week" | "agents" | "improvements" | "updates";

/** In Work mode the chat region shows the messages or the workflow graph. */
export type ChatPane = "messages" | "graph";

/** Two interfaces in one app (spec 10.6): chat-first Work, and Code for agent workflows. */
export type AppMode = "work" | "code";

/** Saved per project in the webview's local storage, so it survives a restart. */
export const MODE_STORAGE_KEY = "ti.modeByProject.v1";
export const CHAT_FLAGS_STORAGE_KEY = "ti.chatFlags.v1";

interface SavedChatFlags {
  pinned: Record<string, boolean>;
  archived: Record<string, boolean>;
}

function loadChatFlags(): SavedChatFlags {
  try {
    const raw = globalThis.localStorage?.getItem(CHAT_FLAGS_STORAGE_KEY);
    if (!raw) return { pinned: {}, archived: {} };
    const parsed = JSON.parse(raw) as Partial<SavedChatFlags>;
    const toBoolMap = (v: unknown): Record<string, boolean> => {
      if (!v || typeof v !== "object") return {};
      const out: Record<string, boolean> = {};
      for (const [k, val] of Object.entries(v as Record<string, unknown>)) {
        if (val === true) out[k] = true;
      }
      return out;
    };
    return { pinned: toBoolMap(parsed.pinned), archived: toBoolMap(parsed.archived) };
  } catch {
    return { pinned: {}, archived: {} };
  }
}

function saveChatFlags(pinned: Record<string, boolean>, archived: Record<string, boolean>): void {
  try {
    globalThis.localStorage?.setItem(CHAT_FLAGS_STORAGE_KEY, JSON.stringify({ pinned, archived }));
  } catch {
    // Storage full or blocked: flags still apply for this session.
  }
}

interface SavedPanelTabs {
  hidden: Record<string, boolean>;
  extra: Record<string, boolean>;
}

function loadPanelTabs(): SavedPanelTabs {
  try {
    const raw = globalThis.localStorage?.getItem(PANEL_TABS_STORAGE_KEY);
    if (!raw) return { hidden: {}, extra: {} };
    const parsed = JSON.parse(raw) as Partial<SavedPanelTabs>;
    const toBoolMap = (v: unknown): Record<string, boolean> => {
      if (!v || typeof v !== "object") return {};
      const out: Record<string, boolean> = {};
      for (const [k, val] of Object.entries(v as Record<string, unknown>)) {
        if (val === true) out[k] = true;
      }
      return out;
    };
    return { hidden: toBoolMap(parsed.hidden), extra: toBoolMap(parsed.extra) };
  } catch {
    return { hidden: {}, extra: {} };
  }
}

function savePanelTabs(hidden: Record<string, boolean>, extra: Record<string, boolean>): void {
  try {
    globalThis.localStorage?.setItem(PANEL_TABS_STORAGE_KEY, JSON.stringify({ hidden, extra }));
  } catch {
    // Storage full or blocked: tab visibility still applies for this session.
  }
}

export function visiblePanelTabs(
  hiddenTabs: Record<string, boolean>,
  enabledExtraTabs: Record<string, boolean>,
): PanelTab[] {
  const core = CORE_PANEL_TABS.filter((id) => !hiddenTabs[id]);
  const extra = EXTRA_PANEL_TABS.filter((id) => Boolean(enabledExtraTabs[id]) && !hiddenTabs[id]);
  const combined = [...core, ...extra];
  return combined.length > 0 ? combined : ["files"];
}

function loadModes(): Record<string, AppMode> {
  try {
    const raw = globalThis.localStorage?.getItem(MODE_STORAGE_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as unknown;
    if (!parsed || typeof parsed !== "object") return {};
    const out: Record<string, AppMode> = {};
    for (const [k, v] of Object.entries(parsed as Record<string, unknown>)) {
      if (v === "work" || v === "code") out[k] = v;
    }
    return out;
  } catch {
    return {};
  }
}

function saveModes(modes: Record<string, AppMode>): void {
  try {
    globalThis.localStorage?.setItem(MODE_STORAGE_KEY, JSON.stringify(modes));
  } catch {
    // Storage full or blocked: the mode still applies for this session.
  }
}

interface UiState {
  view: CenterView;
  panelOpen: boolean;
  tab: PanelTab;
  dockTab: DockTab;
  deskTab: DeskTab;
  /** The graph popped out to fill the window. */
  graphPopout: boolean;
  chatPane: ChatPane;
  /** Mode per project id. A project with no entry is in Work mode. */
  modes: Record<string, AppMode>;
  /** The approval the chat shows, when the user jumped to one that is not first in the queue. */
  focusedApproval: string | null;
  /** The agent selected in the roster or the graph. */
  selectedAgent: string | null;
  /** Selected file in the right panel (project-relative). */
  selectedPath: string | null;
  showDiff: boolean;
  /** Chats in which the user closed the panel: no auto-open there. */
  closedIn: Record<string, boolean>;
  /** Auto-open already happened in this chat, per tab. */
  autoOpened: Record<string, { changes?: boolean; tasks?: boolean }>;
  /** Unsent composer drafts per chat, isolated across chats and projects. */
  drafts: Record<string, string>;
  /** Pinned chat ids (sorted to the top of each project's sidebar list). */
  pinnedChats: Record<string, boolean>;
  /** Archived chat ids (moved into a collapsible Archived section per project). */
  archivedChats: Record<string, boolean>;
  /** Hidden core right-panel tabs. */
  hiddenTabs: Record<string, boolean>;
  /** Enabled optional/upcoming right-panel tabs (Company Brain, Team). */
  enabledExtraTabs: Record<string, boolean>;
  /** Whether 1-click Chrome DevTools MCP attach is enabled. */
  chromeMcpEnabled: boolean;
  setView(view: CenterView): void;
  setTab(tab: PanelTab): void;
  setDockTab(tab: DockTab): void;
  setDeskTab(tab: DeskTab): void;
  setGraphPopout(on: boolean): void;
  setChatPane(pane: ChatPane): void;
  setMode(projectId: string, mode: AppMode): void;
  focusApproval(approvalId: string | null): void;
  selectAgent(agentId: string | null): void;
  openPanel(tab?: PanelTab): void;
  closePanel(chatId: string | null): void;
  selectPath(path: string | null): void;
  setShowDiff(show: boolean): void;
  /** Spec 10.2 auto-open: once per chat and tab, unless the user closed the panel in that chat. */
  autoOpen(chatId: string, tab: "changes" | "tasks"): void;
  setDraft(chatId: string, text: string): void;
  togglePinChat(chatId: string): void;
  setChatArchived(chatId: string, archived: boolean): void;
  hideTab(tabId: PanelTab): void;
  restoreTab(tabId: PanelTab): void;
  resetTabs(): void;
  setChromeMcpEnabled(enabled: boolean): void;
  /** Removes deleted project ids from persisted per-project UI state. */
  pruneProjects(keepIds: Iterable<string>): void;
  /** Removes deleted chat ids from per-chat UI state. */
  pruneChats(keepIds: Iterable<string>): void;
}

const initialFlags = loadChatFlags();
const initialPanelTabs = loadPanelTabs();
const initialChromeMcp = loadChromeMcpConfig();

export const useUi = create<UiState>()((set) => ({
  view: "chat",
  panelOpen: true,
  tab: "files",
  dockTab: "changes",
  deskTab: "home",
  graphPopout: false,
  chatPane: "messages",
  modes: loadModes(),
  focusedApproval: null,
  selectedAgent: null,
  selectedPath: null,
  showDiff: false,
  closedIn: {},
  autoOpened: {},
  drafts: {},
  pinnedChats: initialFlags.pinned,
  archivedChats: initialFlags.archived,
  hiddenTabs: initialPanelTabs.hidden,
  enabledExtraTabs: initialPanelTabs.extra,
  chromeMcpEnabled: initialChromeMcp.enabled,
  setView: (view) => set({ view }),
  setTab: (tab) => set({ tab }),
  setDockTab: (dockTab) => set({ dockTab }),
  setDeskTab: (deskTab) => set({ deskTab }),
  setGraphPopout: (graphPopout) => set({ graphPopout }),
  setChatPane: (chatPane) => set({ chatPane }),
  setMode: (projectId, mode) =>
    set((s) => {
      const modes = { ...s.modes, [projectId]: mode };
      saveModes(modes);
      return { modes };
    }),
  focusApproval: (focusedApproval) => set({ focusedApproval }),
  selectAgent: (selectedAgent) => set({ selectedAgent }),
  openPanel: (tab) => set((s) => ({ panelOpen: true, tab: tab ?? s.tab })),
  closePanel: (chatId) =>
    set((s) => ({
      panelOpen: false,
      closedIn: chatId ? { ...s.closedIn, [chatId]: true } : s.closedIn,
    })),
  selectPath: (selectedPath) => set({ selectedPath, showDiff: false }),
  setShowDiff: (showDiff) => set({ showDiff }),
  autoOpen: (chatId, tab) =>
    set((s) => {
      const done = s.autoOpened[chatId] ?? {};
      if (done[tab] || s.closedIn[chatId]) return s;
      return {
        panelOpen: true,
        tab,
        autoOpened: { ...s.autoOpened, [chatId]: { ...done, [tab]: true } },
      };
    }),
  setDraft: (chatId, text) =>
    set((s) => {
      if (!text) {
        if (!(chatId in s.drafts)) return s;
        return {
          drafts: Object.fromEntries(Object.entries(s.drafts).filter(([k]) => k !== chatId)),
        };
      }
      return { drafts: { ...s.drafts, [chatId]: text } };
    }),
  togglePinChat: (chatId) =>
    set((s) => {
      const pinnedChats = s.pinnedChats[chatId]
        ? Object.fromEntries(Object.entries(s.pinnedChats).filter(([k]) => k !== chatId))
        : { ...s.pinnedChats, [chatId]: true };
      saveChatFlags(pinnedChats, s.archivedChats);
      return { pinnedChats };
    }),
  setChatArchived: (chatId, archived) =>
    set((s) => {
      const archivedChats = archived
        ? { ...s.archivedChats, [chatId]: true }
        : Object.fromEntries(Object.entries(s.archivedChats).filter(([k]) => k !== chatId));
      const pinnedChats = archived
        ? Object.fromEntries(Object.entries(s.pinnedChats).filter(([k]) => k !== chatId))
        : s.pinnedChats;
      saveChatFlags(pinnedChats, archivedChats);
      return { pinnedChats, archivedChats };
    }),
  hideTab: (tabId) =>
    set((s) => {
      const currentVisible = visiblePanelTabs(s.hiddenTabs, s.enabledExtraTabs);
      if (currentVisible.length <= 1) return s;
      const isExtra = EXTRA_PANEL_TABS.includes(tabId);
      const hiddenTabs = isExtra ? s.hiddenTabs : { ...s.hiddenTabs, [tabId]: true };
      const enabledExtraTabs = isExtra
        ? Object.fromEntries(Object.entries(s.enabledExtraTabs).filter(([k]) => k !== tabId))
        : s.enabledExtraTabs;
      const nextVisible = visiblePanelTabs(hiddenTabs, enabledExtraTabs);
      savePanelTabs(hiddenTabs, enabledExtraTabs);
      return {
        hiddenTabs,
        enabledExtraTabs,
        tab: s.tab === tabId ? (nextVisible[0] ?? "files") : s.tab,
      };
    }),
  restoreTab: (tabId) =>
    set((s) => {
      const isExtra = EXTRA_PANEL_TABS.includes(tabId);
      const hiddenTabs = Object.fromEntries(
        Object.entries(s.hiddenTabs).filter(([k]) => k !== tabId),
      );
      const enabledExtraTabs = isExtra
        ? { ...s.enabledExtraTabs, [tabId]: true }
        : s.enabledExtraTabs;
      savePanelTabs(hiddenTabs, enabledExtraTabs);
      return { hiddenTabs, enabledExtraTabs, tab: tabId };
    }),
  resetTabs: () =>
    set(() => {
      savePanelTabs({}, {});
      return { hiddenTabs: {}, enabledExtraTabs: {}, tab: "files" };
    }),
  setChromeMcpEnabled: (enabled) =>
    set(() => {
      const current = loadChromeMcpConfig();
      saveChromeMcpConfig({ ...current, enabled });
      return { chromeMcpEnabled: enabled };
    }),
  pruneProjects: (keepIds) =>
    set((s) => {
      const keep = new Set(keepIds);
      let changed = false;
      const modes: Record<string, AppMode> = {};
      for (const [id, mode] of Object.entries(s.modes)) {
        if (keep.has(id)) modes[id] = mode;
        else changed = true;
      }
      if (!changed) return s;
      saveModes(modes);
      return { modes };
    }),
  pruneChats: (keepIds) =>
    set((s) => {
      const keep = new Set(keepIds);
      let changed = false;
      const closedIn: Record<string, boolean> = {};
      for (const [id, v] of Object.entries(s.closedIn)) {
        if (keep.has(id)) closedIn[id] = v;
        else changed = true;
      }
      const autoOpened: Record<string, { changes?: boolean; tasks?: boolean }> = {};
      for (const [id, v] of Object.entries(s.autoOpened)) {
        if (keep.has(id)) autoOpened[id] = v;
        else changed = true;
      }
      const drafts: Record<string, string> = {};
      for (const [id, v] of Object.entries(s.drafts)) {
        if (keep.has(id)) drafts[id] = v;
        else changed = true;
      }
      const pinnedChats: Record<string, boolean> = {};
      let flagsChanged = false;
      for (const [id, v] of Object.entries(s.pinnedChats)) {
        if (keep.has(id)) pinnedChats[id] = v;
        else {
          changed = true;
          flagsChanged = true;
        }
      }
      const archivedChats: Record<string, boolean> = {};
      for (const [id, v] of Object.entries(s.archivedChats)) {
        if (keep.has(id)) archivedChats[id] = v;
        else {
          changed = true;
          flagsChanged = true;
        }
      }
      if (flagsChanged) saveChatFlags(pinnedChats, archivedChats);
      return changed ? { closedIn, autoOpened, drafts, pinnedChats, archivedChats } : s;
    }),
}));

/** The mode of a project. Work when the project has none saved, or when no project is open. */
export function modeOf(modes: Record<string, AppMode>, projectId: string | null): AppMode {
  return (projectId && modes[projectId]) || "work";
}
