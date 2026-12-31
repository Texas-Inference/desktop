import { create } from "zustand";
import type { Process } from "../core/types.gen";

interface ProcessesState {
  byChat: Record<string, Process[]>;
  set(chatId: string, processes: Process[]): void;
  pruneChats(keepIds: Iterable<string>): void;
}

export const useProcesses = create<ProcessesState>()((set) => ({
  byChat: {},
  set: (chatId, processes) => set((s) => ({ byChat: { ...s.byChat, [chatId]: processes } })),
  pruneChats: (keepIds) =>
    set((s) => {
      const keep = new Set(keepIds);
      const byChat: Record<string, Process[]> = {};
      for (const [id, procs] of Object.entries(s.byChat)) {
        if (keep.has(id)) byChat[id] = procs;
      }
      return { byChat };
    }),
}));
