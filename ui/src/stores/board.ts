import { create } from "zustand";
import type { CoreClient } from "../core/client";
import type { BoardSnapshot, MeetingRoomSnapshot } from "../core/types.gen";

export type BoardSubTab = "kanban" | "flow" | "team" | "decisions" | "gpu-queue";

export const BOARD_ROOT_STORAGE_KEY = "ti.boardRoot.v1";

function loadSavedRoot(): string {
  try {
    return globalThis.localStorage?.getItem(BOARD_ROOT_STORAGE_KEY) ?? "";
  } catch {
    return "";
  }
}

function saveRoot(root: string): void {
  try {
    if (root) globalThis.localStorage?.setItem(BOARD_ROOT_STORAGE_KEY, root);
    else globalThis.localStorage?.removeItem(BOARD_ROOT_STORAGE_KEY);
  } catch {
    // Storage unavailable; keep in-memory only.
  }
}

interface BoardState {
  root: string;
  snapshot: BoardSnapshot | null;
  loading: boolean;
  busyCardId: string | null;
  creatingMeeting: boolean;
  error: string | null;
  activeTab: BoardSubTab;
  agentFilter: string;
  searchQuery: string;
  selectedRoomId: string | null;
  setRoot(root: string): void;
  setActiveTab(tab: BoardSubTab): void;
  setAgentFilter(agent: string): void;
  setSearchQuery(query: string): void;
  selectRoom(roomId: string | null): void;
  clearError(): void;
  loadSnapshot(client: CoreClient, explicitRoot?: string): Promise<BoardSnapshot | null>;
  recordDecision(
    client: CoreClient,
    cardId: string,
    choice: string,
    note: string,
  ): Promise<BoardSnapshot | null>;
  callMeeting(
    client: CoreClient,
    topic: string,
    participants: string[],
    agenda: string,
  ): Promise<MeetingRoomSnapshot | null>;
}

export const useBoard = create<BoardState>()((set, get) => ({
  root: loadSavedRoot(),
  snapshot: null,
  loading: false,
  busyCardId: null,
  creatingMeeting: false,
  error: null,
  activeTab: "kanban",
  agentFilter: "all",
  searchQuery: "",
  selectedRoomId: null,

  setRoot: (root) => {
    const trimmed = root.trim();
    saveRoot(trimmed);
    set({ root: trimmed });
  },

  setActiveTab: (activeTab) => set({ activeTab }),
  setAgentFilter: (agentFilter) => set({ agentFilter }),
  setSearchQuery: (searchQuery) => set({ searchQuery }),
  selectRoom: (selectedRoomId) => set({ selectedRoomId }),
  clearError: () => set({ error: null }),

  loadSnapshot: async (client, explicitRoot) => {
    const target = (explicitRoot ?? get().root).trim();
    if (!target) {
      set({ error: "Choose a workspace or vault folder first." });
      return null;
    }
    if (explicitRoot !== undefined) {
      saveRoot(target);
      set({ root: target });
    }
    set({ loading: true, error: null });
    try {
      const snapshot = await client.boardGetSnapshot(target);
      const currentRoom = get().selectedRoomId;
      const roomStillExists =
        currentRoom && snapshot.meetings.some((m) => m.roomId === currentRoom);
      set({
        snapshot,
        loading: false,
        selectedRoomId: roomStillExists ? currentRoom : (snapshot.meetings[0]?.roomId ?? null),
      });
      return snapshot;
    } catch (err: unknown) {
      set({
        loading: false,
        error: err instanceof Error ? err.message : String(err),
      });
      return null;
    }
  },

  recordDecision: async (client, cardId, choice, note) => {
    const target = get().root.trim();
    if (!target) {
      set({ error: "Choose a workspace or vault folder first." });
      return null;
    }
    set({ busyCardId: cardId, error: null });
    try {
      const snapshot = await client.boardRecordDecision(target, cardId, choice, note);
      set({ snapshot, busyCardId: null });
      return snapshot;
    } catch (err: unknown) {
      set({
        busyCardId: null,
        error: err instanceof Error ? err.message : String(err),
      });
      return null;
    }
  },

  callMeeting: async (client, topic, participants, agenda) => {
    const target = get().root.trim();
    if (!target) {
      set({ error: "Choose a workspace or vault folder first." });
      return null;
    }
    set({ creatingMeeting: true, error: null });
    try {
      const room = await client.boardCallMeeting(target, topic, participants, agenda);
      const snapshot = await client.boardGetSnapshot(target);
      set({
        snapshot,
        creatingMeeting: false,
        selectedRoomId: room.roomId,
        activeTab: "decisions",
      });
      return room;
    } catch (err: unknown) {
      set({
        creatingMeeting: false,
        error: err instanceof Error ? err.message : String(err),
      });
      return null;
    }
  },
}));
