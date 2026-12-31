import { create } from "zustand";
import { plainText } from "../lib/terminalMessage";

/** Output kept per terminal for redraws and "Send to agent". */
export const TERMINAL_BUFFER = 256 * 1024;

export interface TerminalTab {
  /** The core's terminal id (`terminal_open`). */
  id: string;
  projectId: string;
  cwd: string;
  title: string;
  exited: boolean;
}

interface TerminalsState {
  tabs: TerminalTab[];
  active: string | null;
  /** Active terminal id per project, preventing cross-project selection leaks. */
  activeByProject: Record<string, string | null>;
  open: boolean;
  maximized: boolean;
  height: number;
  /** Raw output per terminal, capped. */
  output: Record<string, string>;
  /** Output since the user last pressed Enter, per terminal: the last command's output. */
  lastRun: Record<string, string>;
  addTab(tab: TerminalTab): void;
  closeTab(id: string): void;
  setActive(id: string): void;
  setOpen(open: boolean): void;
  setMaximized(max: boolean): void;
  setHeight(h: number): void;
  append(id: string, data: string): void;
  markInput(id: string, data: string): void;
  exited(id: string): void;
  /** Removes tabs, output buffers, and per-project active selections for deleted projects. */
  pruneProjects(keepIds: Iterable<string>): void;
}

export const TERMINAL_MIN = 140;
export const TERMINAL_DEFAULT = 280;

export const useTerminals = create<TerminalsState>()((set) => ({
  tabs: [],
  active: null,
  activeByProject: {},
  open: false,
  maximized: false,
  height: TERMINAL_DEFAULT,
  output: {},
  lastRun: {},
  addTab: (tab) =>
    set((s) => ({
      tabs: [...s.tabs, tab],
      active: tab.id,
      activeByProject: { ...s.activeByProject, [tab.projectId]: tab.id },
      open: true,
    })),
  closeTab: (id) =>
    set((s) => {
      const closed = s.tabs.find((t) => t.id === id);
      const tabs = s.tabs.filter((t) => t.id !== id);
      const activeByProject = { ...s.activeByProject };
      if (closed && activeByProject[closed.projectId] === id) {
        const nextForProject = tabs.filter((t) => t.projectId === closed.projectId).at(-1);
        activeByProject[closed.projectId] = nextForProject?.id ?? null;
      }
      const output = Object.fromEntries(Object.entries(s.output).filter(([k]) => k !== id));
      const lastRun = Object.fromEntries(Object.entries(s.lastRun).filter(([k]) => k !== id));
      return {
        tabs,
        active: s.active === id ? (tabs.at(-1)?.id ?? null) : s.active,
        activeByProject,
        output,
        lastRun,
        open: tabs.length > 0 && s.open,
        maximized: tabs.length > 0 && s.maximized,
      };
    }),
  setActive: (active) =>
    set((s) => {
      const tab = s.tabs.find((t) => t.id === active);
      return {
        active,
        activeByProject: tab
          ? { ...s.activeByProject, [tab.projectId]: active }
          : s.activeByProject,
      };
    }),
  setOpen: (open) => set({ open }),
  setMaximized: (maximized) => set({ maximized }),
  setHeight: (height) => set({ height: Math.max(TERMINAL_MIN, Math.round(height)) }),
  append: (id, data) =>
    set((s) => ({
      output: { ...s.output, [id]: ((s.output[id] ?? "") + data).slice(-TERMINAL_BUFFER) },
      lastRun: {
        ...s.lastRun,
        [id]: ((s.lastRun[id] ?? "") + plainText(data)).slice(-TERMINAL_BUFFER),
      },
    })),
  // Enter starts a new command: its output starts empty.
  markInput: (id, data) =>
    set((s) => (data.includes("\r") ? { lastRun: { ...s.lastRun, [id]: "" } } : s)),
  exited: (id) =>
    set((s) => ({ tabs: s.tabs.map((t) => (t.id === id ? { ...t, exited: true } : t)) })),
  pruneProjects: (keepIds) =>
    set((s) => {
      const keep = new Set(keepIds);
      const removedTabIds = new Set(s.tabs.filter((t) => !keep.has(t.projectId)).map((t) => t.id));
      const tabs = s.tabs.filter((t) => keep.has(t.projectId));
      const keepTabIds = new Set(tabs.map((t) => t.id));
      let changed = removedTabIds.size > 0;
      const activeByProject: Record<string, string | null> = {};
      for (const [pid, tid] of Object.entries(s.activeByProject)) {
        if (keep.has(pid)) {
          const nextTid =
            tid && keepTabIds.has(tid) ? tid : (tabs.find((t) => t.projectId === pid)?.id ?? null);
          if (nextTid !== tid) changed = true;
          activeByProject[pid] = nextTid;
        } else {
          changed = true;
        }
      }
      const output: Record<string, string> = {};
      for (const [tid, buf] of Object.entries(s.output)) {
        if (!removedTabIds.has(tid) && keepTabIds.has(tid)) output[tid] = buf;
        else changed = true;
      }
      const lastRun: Record<string, string> = {};
      for (const [tid, buf] of Object.entries(s.lastRun)) {
        if (!removedTabIds.has(tid) && keepTabIds.has(tid)) lastRun[tid] = buf;
        else changed = true;
      }
      const active =
        s.active && !removedTabIds.has(s.active) && keepTabIds.has(s.active)
          ? s.active
          : (tabs[0]?.id ?? null);
      if (active !== s.active) changed = true;
      const open = tabs.length > 0 && s.open;
      const maximized = tabs.length > 0 && s.maximized;
      if (open !== s.open || maximized !== s.maximized) changed = true;
      if (!changed) return s;
      return {
        tabs,
        active,
        activeByProject,
        output,
        lastRun,
        open,
        maximized,
      };
    }),
}));
